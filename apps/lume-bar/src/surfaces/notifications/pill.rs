//! Unified Ultra Compact 400 px notification card shared 1:1 by Quick Toasts
//! and the Notification Center.
//!
//! Consistent 4-zone anatomy across 100% of notifications:
//! - **Zone 0 (hover-only)**: floating 20×20 circular `×` button overhanging the
//!   top-left corner (`-6, -6`), so close controls never steal horizontal text width.
//! - **Zone 1 (fixed 34×34 left)**: app squircle (`r=9`) or circular contact
//!   avatar with a 15×15 mini app badge bottom-right.
//! - **Zone 2 (center, 100% remaining width)**: 13px Bold title + subtle `· AppName`
//!   + 11px timestamp top-right, 12px Regular body (2 lines collapsed, full when
//!   expanded), plus optional subtle stack count hint (`+N notifications`). Action
//!   buttons NEVER sit beside the body text.
//! - **Zone 3 (right optional)**: 42×42 rounded (`r=8`) media thumbnail
//!   (screenshot preview) or color swatch.
//! - **Zone 4 (compact bottom action strip)**: equal-width 24px action buttons
//!   inside the same rounded card whenever the notification has 1+ real actions,
//!   Screenshot (`Open / Folder / Trash`), or Color Picker (`HEX / RGB / HSL`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Font, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, container, mouse_area, svg};
use lume_shell_core::icons;
use lume_shell_core::notifications::{Image, Notification, Urgency, apps, in_use};
use lume_ui::palette::FrameColors;
use lume_ui::text::{self as ui_text, Style as TextStyle};

use super::nevoa;
use crate::surfaces::kit;
use crate::{Look, symbols};

/// Canonical default inner card width shared 1:1 by Quick Toasts and Notification Center.
pub const CARD_W: f32 = lume_shell_core::notifications::CARD_WIDTH_DEFAULT;
/// Main upper band height (Ultra Compact: 9+9 px padding + 16 px title + 2 px gap + 30 px 2-line body).
pub const PILL_H: f32 = 68.0;
/// Lower action strip height (1 px crisp divider + compact 24 px buttons).
pub const FOOTER_H: f32 = 36.0;
/// Top and left overhang reserved around the card so the floating top-left `×`
/// button (`20×20` at `-6, -6`) renders cleanly without clipping.
pub const CLOSE_OVERHANG: f32 = 6.0;
pub const RADIUS: f32 = 16.0;
/// The cards' corners on the popups' material (F70, the approved preview).
pub const GLASS_RADIUS: f32 = 24.0;

/// A card's corners: [`GLASS_RADIUS`] on the popups' material, else [`RADIUS`].
pub fn radius(look: &Look) -> f32 {
    if kit::nevoa() {
        return nevoa::card_radius();
    }
    if look.glass.is_some() { GLASS_RADIUS } else { RADIUS }
}

/// The corners the stacked cards are cut and shaded by, and the toasts' blur.
pub fn corner() -> f32 {
    if kit::nevoa() { nevoa::card_radius() } else { RADIUS }
}

/// The action strip's height: [`FOOTER_H`], or the new look's.
pub fn footer_h() -> f32 {
    if kit::nevoa() { nevoa::FOOTER_H } else { FOOTER_H }
}

/// The upper band's height: [`PILL_H`], and on the new look the taller one a
/// larger text needs.
pub fn band_h() -> f32 {
    if !kit::nevoa() {
        return PILL_H;
    }
    band_for(TextStyle::Headline.line_height(), TextStyle::Callout.line_height(), TextStyle::Footnote.line_height())
}

/// The title over two lines of body, or over one and the stack's count, with
/// the space [`PILL_H`] leaves above and below them.
fn band_for(title: f32, body: f32, count: f32) -> f32 {
    const AROUND: f32 = 20.0;
    let two_lines = title + TEXT_GAP + 2.0 * body;
    let counted = title + TEXT_GAP + body + TEXT_GAP + count;
    PILL_H.max(AROUND + two_lines.max(counted))
}

/// The corners of a card's icon.
fn icon_radius() -> f32 {
    if kit::nevoa() { nevoa::icon_radius() } else { ICON_RADIUS }
}

/// `content` as a card of the popups' glass (`look.glass`): the material's
/// card at Popup transparency, the lens's light inside its edge and the
/// wire, its two contact shadows.
/// Without the material, `content` as it is.
pub fn glass_card<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32) -> Element<'a, M> {
    match look.glass {
        Some(g) => lume_ui::frame::framed(content, g.card, radius, look.card.frame, g.contact[0])
            .and_shadow(g.contact[1])
            .lens(g.tone)
            .edge(g.card_edge)
            .into(),
        None => content.into(),
    }
}

pub const ICON_SIZE: f32 = 34.0;
const ICON_INNER: f32 = 18.0;
const ICON_RADIUS: f32 = 9.0;
const MAIN_PAD_V: f32 = 9.0;
const MAIN_PAD_H: f32 = 11.0;
const MAIN_GAP: f32 = 9.0;
/// Between the lines of a card.
const TEXT_GAP: f32 = 2.0;
const MEDIA_THUMB: f32 = 42.0;
const MEDIA_RADIUS: f32 = 8.0;
const CLOSE_SIZE: f32 = 20.0;

pub const PEEK_H: f32 = 6.0;
pub const PEEK_H2: f32 = 11.0;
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
    /// The card's width.
    pub card_w: f32,
    /// Over the desktop by itself, not one of a list (the new look's shadow).
    pub loose: bool,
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
    /// Optional animated `"+N notifications"` stack hint `(total_count, factor 0..=1)`.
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

/// Whether this notification renders Zone 4 (the compact bottom action strip).
pub fn has_footer(n: &Notification) -> bool {
    n.color().is_some() || !n.shot_path().is_empty() || !n.button_actions().is_empty()
}

/// Inner card height (excluding `CLOSE_OVERHANG`), used to align stacked back blades.
pub fn card_inner_height(n: &Notification) -> f32 {
    band_h() + if has_footer(n) { footer_h() } else { 0.0 }
}

/// Total vertical footprint of one collapsed card (including the 6 px top overhang
/// for the floating top-left close button).
pub fn card_height(n: &Notification) -> f32 {
    card_inner_height(n) + CLOSE_OVERHANG
}

/// Copies `text` to the Wayland clipboard in `app.slice` via `memfd_create` stdin.
pub fn copy_text(text: &str) {
    lume_shell_core::detached::copy_text(text);
}

/// Launches `program` in a detached session with null stdio, without waiting for it.
pub(crate) fn spawn_detached<I, S>(program: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    lume_shell_core::detached::launch(program, args);
}

/// Lines a body gets with the stack count at `hint`: one while the pile is
/// closed, two as soon as it starts to open. In the new look a pile that closes
/// has one from its first frame: the words are then as they stay, and none
/// changes when the pile has all but stopped.
fn body_lines(hint: f32, closing: bool, nevoa: bool) -> usize {
    if nevoa && closing || hint > if nevoa { 0.995 } else { 0.5 } { 1 } else { 2 }
}

/// The height kept for the body of a pile that closes, whose second line is
/// gone and whose count grows in its place: the title stays put.
fn closing_body_h(body_w: f32, room: f32, hint: f32) -> f32 {
    let lines = if body_w > room { 2.0 - hint.clamp(0.0, 1.0) } else { 1.0 };
    TextStyle::Callout.line_height() * lines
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

    // ===== ZONE 1: Fixed 34×34 left icon slot =====
    let left_icon: Element<'a, M> = if let Some((_, (r, g, b))) = &color {
        color_app_icon(Color::from_rgb8(*r, *g, *b), look)
    } else if is_shot {
        shot_app_icon(look, shot_failed(n))
    } else {
        icon_slot(n, look, t, o.bg)
    };

    // ===== ZONE 2: Center text column (100% remaining card width) =====
    let title_str = if let Some((hex, _)) = &color {
        format!("{hex} copied")
    } else {
        apps::title(n)
    };
    let app_label = if !n.app.name.trim().is_empty() {
        n.app.name.trim()
    } else {
        n.app_name.trim()
    };
    let show_app_sub = !app_label.is_empty() && !app_label.eq_ignore_ascii_case(title_str.trim());
    let show_expand_chevron = !slot_count && (o.can_expand || expanded);
    let media = if color.is_some() || is_shot { MEDIA_THUMB + MAIN_GAP } else { 0.0 };
    let show_app_sub = show_app_sub
        && (!kit::nevoa() || nevoa::app_fits(&title_str, app_label, &time_text(n.received_at), o.card_w - media, show_expand_chevron));

    let title_el = if color.is_some() {
        ui_text::mono(title_str, TextStyle::Body)
            .font(Font { weight: cosmic::iced::font::Weight::Bold, ..TextStyle::Body.font_mono() })
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(look.fg))
    } else {
        ui_text::emphasized(title_str, TextStyle::Headline)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(if shot_failed(n) && !kit::nevoa() { look.danger } else { look.fg }))
    };

    let small_ink = if kit::nevoa() { nevoa::faint(look) } else { look.fg_subtle };
    let mut left_head: Vec<Element<'a, M>> = vec![title_el.into()];
    if show_app_sub {
        left_head.push(
            ui_text::subheadline(format!("· {app_label}"))
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(small_ink))
                .into(),
        );
    }
    let left_head_row = widget::row::with_children(left_head).spacing(4).align_y(Alignment::Center);

    let mut head_items: Vec<Element<'a, M>> = vec![container(left_head_row).width(Length::Fill).clip(true).into()];
    if show_expand_chevron {
        if let Some(toggle_msg) = m.slot.clone() {
            head_items.push(expand_chevron_btn(expanded, look, toggle_msg));
        }
    }
    head_items.push(
        ui_text::subheadline(time_text(n.received_at))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(small_ink))
            .into(),
    );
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

    let body_ink = if kit::nevoa() { nevoa::body(look) } else { Color::from_rgba(look.fg.r, look.fg.g, look.fg.b, 0.82) };

    let mut text_col: Vec<Element<'a, M>> = vec![head_row.into()];

    if !body_text_str.is_empty() {
        // Stacked cards also show "+N notifications" underneath, so cap body at 1 line.
        let closing = kit::nevoa() && !expanded && slot_count && hint_factor < 0.995;
        let max_lines = body_lines(hint_factor, closing, kit::nevoa());
        let closing_h = closing.then(|| {
            let wide = ui_text::width(&body_text_str, TextStyle::Callout.font(), TextStyle::Callout.size());
            closing_body_h(wide, super::body_width(o.card_w) - media, hint_factor)
        });
        let b = ui_text::callout(body_text_str)
            .wrapping(Wrapping::Word)
            .class(cosmic::style::Text::Color(body_ink));
        let b = if expanded { b } else { b.ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(max_lines))) };
        let b = b.width(Length::Fill);
        if let Some(h) = closing_h {
            text_col.push(container(b).height(h).clip(true).width(Length::Fill).into());
        } else if kit::nevoa() && !expanded && show_hint && max_lines > 1 {
            // The second line takes the height the count releases: the title stays put.
            text_col.push(container(b).max_height(TextStyle::Callout.line_height() * (2.0 - hint_factor)).clip(true).width(Length::Fill).into());
        } else {
            text_col.push(b.into());
        }
    }

    if show_hint {
        let extra = hint_count - 1;
        let hint = if extra == 1 {
            "+1 notification".to_string()
        } else {
            format!("+{extra} notifications")
        };
        let hint_col = Color { a: small_ink.a * hint_factor * hint_factor, ..small_ink };
        let hint_text = ui_text::emphasized(hint, TextStyle::Footnote)
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(hint_col));
        if hint_factor < 0.995 {
            // Smoothly release the footnote line's height while it dissolves so
            // title + body glide softly into vertical center with zero snap.
            let line_h = if kit::nevoa() { TextStyle::Footnote.line_height() } else { 13.0 };
            let h = (line_h * hint_factor).max(1.0);
            text_col.push(container(hint_text).height(h).clip(true).width(Length::Fill).into());
        } else {
            text_col.push(hint_text.into());
        }
    }

    let center_block = widget::column::with_children(text_col).spacing(TEXT_GAP).width(Length::Fill);

    // ===== ZONE 3: Optional 42×42 right media slot (Screenshot thumb / Color swatch) =====
    let mut main_items: Vec<Element<'a, M>> = vec![left_icon, center_block.into()];
    if let Some((_, (r, g, b))) = &color {
        main_items.push(right_color_swatch(Color::from_rgb8(*r, *g, *b), look));
    } else if is_shot {
        main_items.push(right_shot_thumb(n, shot_path, look));
    }

    let main_row = widget::row::with_children(main_items)
        .spacing(MAIN_GAP)
        .align_y(if expanded { Alignment::Start } else { Alignment::Center })
        .padding(Padding { top: MAIN_PAD_V, right: MAIN_PAD_H, bottom: MAIN_PAD_V, left: MAIN_PAD_H });

    let main_band: Element<'a, M> = if expanded {
        container(main_row).width(Length::Fill).into()
    } else {
        container(main_row)
            .width(Length::Fill)
            .height(Length::Fixed(band_h()))
            .align_y(Alignment::Center)
            .clip(true)
            .into()
    };

    // The new look's card under the pointer, where it has buttons on it, and
    // the look they are drawn with.
    let buttons = color.is_some() || is_shot || !btn_actions.is_empty();
    let hot = o.hovered && o.hover_veil;
    let (hot_card, keys) = if kit::nevoa() && o.hover_veil && buttons {
        let (card, keys) = nevoa::pointed_with_buttons(look);
        if hot { (Some(card), keys) } else { (None, nevoa::unpointed(look, &keys)) }
    } else {
        (None, *look)
    };

    // ===== ZONE 4: Optional compact bottom action strip =====
    let footer_el: Option<Element<'a, M>> = if let Some((hex, (r, g, b))) = color {
        let rgb = color_rgb(r, g, b);
        let hsl = color_hsl(r, g, b);
        let btns = vec![
            footer_pill_button(
                if o.color_copied == Some("HEX") { "Copied ✓" } else { "HEX" }.to_string(),
                &keys,
                if o.color_copied == Some("HEX") { ActionTone::Success } else { ActionTone::Neutral },
                m.copy.as_deref().map(|f| f("HEX", hex)),
            ),
            footer_pill_button(
                if o.color_copied == Some("RGB") { "Copied ✓" } else { "RGB" }.to_string(),
                &keys,
                if o.color_copied == Some("RGB") { ActionTone::Success } else { ActionTone::Neutral },
                m.copy.as_deref().map(|f| f("RGB", rgb)),
            ),
            footer_pill_button(
                if o.color_copied == Some("HSL") { "Copied ✓" } else { "HSL" }.to_string(),
                &keys,
                if o.color_copied == Some("HSL") { ActionTone::Success } else { ActionTone::Neutral },
                m.copy.as_deref().map(|f| f("HSL", hsl)),
            ),
        ];
        Some(footer_band(btns, o.bg, look))
    } else if is_shot {
        let mut btns: Vec<Element<'a, M>> = vec![footer_pill_button(
            "Open".to_string(),
            &keys,
            ActionTone::Primary,
            m.shot.as_deref().map(|f| f("open")),
        )];
        if n.shot_saved() {
            btns.push(footer_pill_button(
                "Folder".to_string(),
                &keys,
                ActionTone::Neutral,
                m.shot.as_deref().map(|f| f("folder")),
            ));
            btns.push(footer_pill_button(
                "Trash".to_string(),
                &keys,
                ActionTone::Danger,
                m.shot.as_deref().map(|f| f("trash")),
            ));
        }
        Some(footer_band(btns, o.bg, look))
    } else if !btn_actions.is_empty() {
        let shown = btn_actions.len().min(3);
        let btns: Vec<Element<'a, M>> = btn_actions
            .iter()
            .take(3)
            .enumerate()
            .map(|(idx, (key, label))| {
                let tone = if is_destructive_action(key, label) {
                    ActionTone::Danger
                } else if idx == 0 {
                    ActionTone::Primary
                } else {
                    ActionTone::Neutral
                };
                let label = if kit::nevoa() { nevoa::short(label, o.card_w, shown) } else { (*label).to_string() };
                footer_pill_button(
                    label,
                    &keys,
                    tone,
                    m.invoke.as_deref().filter(|_| *key != in_use::WAITS).map(|f| f((*key).to_string())),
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

    if kit::nevoa() {
        let press = if slot_count { m.slot.unwrap_or(m.activate) } else { m.activate };
        // One that is `hot` already is drawn as it is.
        let (sheet, hot) = hot_card.as_ref().map_or((look, hot), |card| (card, false));
        let card = if o.loose {
            nevoa::loose(sheet, card_body, nevoa::card_radius(), Length::Fill, hot)
        } else {
            nevoa::card(sheet, card_body, nevoa::card_radius(), Length::Fill, hot)
        };
        return with_close(card, look, o.hovered, press, m.dismiss, m.enter, m.exit);
    }
    let bg = o.bg;
    let veil = (o.hovered && o.hover_veil).then_some(t.hover);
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

    let panel = veil.map_or(bg, |v| over(bg, v));
    let card: Element<'a, M> = match look.glass {
        // On the glass: the material's frame and contact shadows; the veil
        // keeps the card's opacity (lume-comp reads it).
        Some(g) => lume_ui::frame::framed(container(card_body).width(Length::Fill), panel, GLASS_RADIUS, look.card.frame, g.contact[0])
            .and_shadow(g.contact[1])
            .lens(g.tone)
            .edge(g.card_edge)
            .into(),
        None => lume_ui::frame::framed(
            container(card_body).width(Length::Fill),
            panel,
            RADIUS,
            FrameColors::new(look.dark, panel),
            shadow,
        )
        .into(),
    };

    let press_msg = if slot_count {
        m.slot.unwrap_or(m.activate)
    } else {
        m.activate
    };

    with_close(card, look, o.hovered, press_msg, m.dismiss, m.enter, m.exit)
}

/// The card of `n` with nothing on it, as tall and in the same place.
pub fn blank<'a, M: 'a>(n: &Notification, look: &Look) -> Element<'a, M> {
    let space = widget::Space::new().width(Length::Fill).height(card_inner_height(n));
    container(nevoa::card(look, space, nevoa::card_radius(), Length::Fill, false))
        .padding(Padding { top: CLOSE_OVERHANG, left: CLOSE_OVERHANG, right: 0.0, bottom: 0.0 })
        .width(Length::Fill)
        .into()
}

/// ZONE 0: `card`, pressed as a whole, with the floating × at its top left
/// while hovered (zero layout shift).
fn with_close<'a, M: Clone + 'static>(
    card: Element<'a, M>,
    look: &Look,
    hovered: bool,
    press: M,
    dismiss: M,
    enter: M,
    exit: M,
) -> Element<'a, M> {
    let padded_card: Element<'a, M> = container(
        mouse_area(card)
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(press),
    )
    .padding(Padding { top: CLOSE_OVERHANG, left: CLOSE_OVERHANG, right: 0.0, bottom: 0.0 })
    .width(Length::Fill)
    .into();

    let mut stack_layers: Vec<Element<'a, M>> = vec![padded_card];
    if hovered {
        stack_layers.push(floating_close_button(look, dismiss));
    }

    let stacked = cosmic::iced::widget::Stack::with_children(stack_layers).width(Length::Fill);
    mouse_area(stacked).on_enter(enter).on_exit(exit).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionTone {
    Neutral,
    Primary,
    Danger,
    Success,
}

fn is_destructive_action(key: &str, label: &str) -> bool {
    const WORDS: &[&str] = &["lixeira", "trash", "delete", "excluir", "apagar", "remove", "discard"];
    let k = key.trim().to_lowercase();
    let l = label.trim().to_lowercase();
    WORDS.contains(&k.as_str())
        || WORDS.contains(&l.as_str())
        || l.split_whitespace().any(|tok| WORDS.contains(&tok))
}

fn footer_band<'a, M: 'static>(btns: Vec<Element<'a, M>>, card_bg: Color, look: &Look) -> Element<'a, M> {
    if kit::nevoa() {
        return nevoa::footer(look, btns);
    }
    let corner = radius(look) - 1.0;
    let veil = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.025)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.025)
    };
    let tint = over(card_bg, veil);
    let div_col = look.divider;
    let sep = container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(div_col)),
            ..Default::default()
        })));
    let row = widget::row::with_children(btns)
        .spacing(6)
        .align_y(Alignment::Center)
        .width(Length::Fill);
    let band = container(
        widget::column::with_children(vec![
            sep.into(),
            container(row)
                .padding(Padding { top: 5.0, right: 7.0, bottom: 5.0, left: 7.0 })
                .width(Length::Fill)
                .height(FOOTER_H - 2.0)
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
                bottom_right: corner,
                bottom_left: corner,
            },
            ..Default::default()
        },
        ..Default::default()
    })));
    // One pixel in from the card's sides and foot, as the panel is: its
    // tint stops inside the card's frame, its corners those of the panel.
    // The buttons stay where they were.
    container(band).padding(Padding { top: 0.0, right: 1.0, bottom: 1.0, left: 1.0 }).width(Length::Fill).into()
}

fn expand_chevron_btn<M: Clone + 'static>(expanded: bool, look: &Look, msg: M) -> Element<'static, M> {
    if kit::nevoa() {
        return nevoa::chevron(look, expanded, msg);
    }
    let rest = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.07)
    };
    let hover = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.17)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.13)
    };
    let fg = look.fg_subtle;
    let hover_fg = look.fg;
    let icon = if expanded { "chevron_up" } else { "chevron_down" };

    widget::button::custom(container(glyph(icon, 8.5, fg)).center(16))
        .padding(0)
        .width(16)
        .height(16)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| action_btn_style(rest, fg, 999.0)),
            disabled: Box::new(move |_| action_btn_style(rest, fg, 999.0)),
            hovered: Box::new(move |_, _| action_btn_style(hover, hover_fg, 999.0)),
            pressed: Box::new(move |_, _| action_btn_style(hover, hover_fg, 999.0)),
        })
        .on_press(msg)
        .into()
}

fn footer_pill_button<M: Clone + 'static>(
    label: String,
    look: &Look,
    tone: ActionTone,
    msg: Option<M>,
) -> Element<'static, M> {
    if kit::nevoa() {
        use lume_ui::shell::button::Kind;
        let kind = match tone {
            ActionTone::Neutral => Kind::Neutral,
            ActionTone::Primary => Kind::Chosen,
            // Soft, as drawn: the trash gives it back.
            ActionTone::Danger => Kind::Stop,
            ActionTone::Success => Kind::Good,
        };
        return nevoa::action(look, label, kind, msg);
    }
    let neutral_rest = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.09)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.07)
    };
    let neutral_hover = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.16)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.13)
    };
    let neutral_pressed = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.22)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.18)
    };
    let danger_hover = Color { a: if look.dark { 0.22 } else { 0.14 }, ..look.danger };

    let (rest, hover, pressed, fg, hover_fg) = match tone {
        ActionTone::Primary => (
            look.accent_soft,
            look.accent_soft_hover,
            look.accent_soft_hover,
            look.accent,
            look.accent,
        ),
        ActionTone::Danger => (neutral_rest, danger_hover, danger_hover, look.danger, look.danger),
        ActionTone::Success => (look.success, look.success, look.success, Color::WHITE, Color::WHITE),
        ActionTone::Neutral => (neutral_rest, neutral_hover, neutral_pressed, look.fg, look.fg),
    };

    let content = container(
        ui_text::emphasized(label, TextStyle::Subheadline)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))),
    )
    .width(Length::Fill)
    .height(24.0)
    .padding([0.0, 8.0])
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    widget::button::custom(content)
        .padding(0)
        .width(Length::Fill)
        .height(24.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| action_btn_style(rest, fg, 8.0)),
            disabled: Box::new(move |_| action_btn_style(rest, fg, 8.0)),
            hovered: Box::new(move |_, _| action_btn_style(hover, hover_fg, 8.0)),
            pressed: Box::new(move |_, _| action_btn_style(pressed, hover_fg, 8.0)),
        })
        .on_press_maybe(msg)
        .into()
}

fn action_btn_style(bg: Color, fg: Color, radius: f32) -> cosmic::widget::button::Style {
    cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: radius.into(),
        text_color: Some(fg),
        icon_color: Some(fg),
        ..Default::default()
    }
}

/// Floating 22×22 circular `×` button pinned at `(0, 0)` (overhanging the card's
/// top-left corner at `-6, -6`, matching macOS Tahoe).
fn floating_close_button<M: Clone + 'static>(look: &Look, msg: M) -> Element<'static, M> {
    if kit::nevoa() {
        return nevoa::close(look, CLOSE_SIZE, msg);
    }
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
    let shadow = match look.glass {
        // Over the glass's edge: never dark enough for lume-comp to take it for card.
        Some(g) => g.contact[0],
        None => Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if look.dark { 0.45 } else { 0.22 }),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 6.0,
        },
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
    let new_look = kit::nevoa();
    // The blades are cards too: in the opaque frame, their rim from their own glass.
    let blade = |color: Color, radius: f32| -> Element<'a, M> {
        lume_ui::frame::framed(
            container(widget::Space::new().width(Length::Fill).height(card_inner_h)).width(Length::Fill),
            color,
            radius,
            if look.glass.is_some() { look.card.frame } else { FrameColors::new(look.dark, color) },
            Shadow::default(),
        )
        // On the glass, the lens's light like the card in front (R-F70 m4).
        .lens(look.glass.map(|g| g.tone))
        .edge(look.glass.map_or(lume_ui::relief::Edge::Widget, |g| g.card_edge))
        .into()
    };
    // On the glass the blades are the material's card, as opaque as it.
    let glass_card = look.glass.map(|g| g.card);
    let corner = radius(look);
    let color1 = glass_card.unwrap_or(Color { a: (t.peek.a * 0.90).clamp(0.45, 0.96), ..t.peek });
    let mut layers: Vec<Element<'a, M>> = Vec::with_capacity(3);
    if count >= 3 {
        let color2 = glass_card.unwrap_or(Color { a: (t.peek.a * 0.72).clamp(0.32, 0.85), ..t.peek });
        layers.push(
            container(if new_look { nevoa::behind(look, card_inner_h, true, (PEEK_H2 - PEEK_H) * f) } else { blade(color2, corner - 2.0) })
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
    layers.push(
        container(if new_look { nevoa::behind(look, card_inner_h, false, PEEK_H * f) } else { blade(color1, corner - 1.0) })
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

/// How long a notification says "now" for, in ms.
const NOW_MS: i64 = 60_000;

/// Whether what came at `ms` is still "now" at `clock`. A clock set back
/// leaves it in the future: that is not now.
fn is_now(ms: i64, clock: i64) -> bool {
    (0..NOW_MS).contains(&(clock - ms))
}

/// When the next of `times` stops being "now", if any still is.
fn next_turn(times: impl Iterator<Item = i64>, clock: i64) -> Option<Duration> {
    times.filter(|&ms| is_now(ms, clock)).map(|ms| Duration::from_millis((ms + NOW_MS - clock) as u64)).min()
}

/// One message each time a notification stops being "now", and none
/// meanwhile: nobody has to touch the card for its hour to come.
pub fn turns() -> impl cosmic::iced::futures::Stream<Item = ()> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let Some(mut rx) = lume_shell_core::notifications::watch() else { return };
        loop {
            let next = {
                let state = rx.borrow_and_update();
                let times = state.list.iter().map(|n| n.received_at);
                next_turn(times, chrono::Local::now().timestamp_millis())
            };
            let turned = async {
                match next {
                    // Past the minute, never on its edge.
                    Some(left) => tokio::time::sleep(left + Duration::from_millis(20)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = turned => if out.send(()).await.is_err() { return },
                changed = rx.changed() => if changed.is_err() { return },
            }
        }
    })
}

/// "14:32" today, "dd/MM HH:mm" another day; the new look, "now" at first.
pub fn time_text(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    if kit::nevoa() && is_now(ms, Local::now().timestamp_millis()) {
        return "now".into();
    }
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

// ===== Zone 1: Left 34×34 Icon Slot =====

/// The sign of what is in use, on its card and in the bar.
pub fn in_use_symbol(kind: in_use::Kind) -> &'static str {
    match kind {
        in_use::Kind::Sidecar => "device_tablet_portrait",
        in_use::Kind::Mirror => "device_phone_portrait",
        in_use::Kind::Universal => "link",
    }
}

/// The shell's own: on the accent while it is on.
fn own_icon<'a, M: 'static>(own: &in_use::Own, look: &Look) -> Element<'a, M> {
    let (kind, on) = match own {
        in_use::Own::InUse(kind) => (*kind, true),
        in_use::Own::TurnedOff(_) | in_use::Own::Paused(_) => (in_use::Kind::Universal, false),
    };
    let (fill, ink, radius) = match (on, kit::nevoa()) {
        (true, true) => (look.accent, look.control.on_accent, icon_radius()),
        (true, false) => (look.accent, look.fg_on_accent, ICON_RADIUS),
        (false, true) => (look.control.fill_2, look.fg, icon_radius()),
        (false, false) => (look.glyph_bg, look.fg, ICON_RADIUS),
    };
    nevoa::icon_plate(glyph(in_use_symbol(kind), ICON_INNER, ink), ICON_SIZE, fill, radius)
}

fn icon_slot<'a, M: 'static>(n: &'a Notification, look: &Look, t: &Tokens, bg: Color) -> Element<'a, M> {
    if let Some(own) = &n.own {
        own_icon(own, look)
    } else if let Some(avatar) = avatar(n) {
        let badge = app_icon(&n.app.icon, 9.0, look.fg);
        let badge_bg = Color { a: 1.0, ..bg };
        let badge_edge = look.card.edge;
        let badge = container(badge).center(15).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(badge_bg)),
                border: Border { radius: 5.0.into(), width: 1.0, color: badge_edge },
                ..Default::default()
            }
        })));
        let pic = avatar
            .width(ICON_SIZE)
            .height(ICON_SIZE)
            .content_fit(ContentFit::Cover)
            .border_radius([ICON_SIZE / 2.0; 4]);
        cosmic::iced::widget::stack![
            container(pic).width(ICON_SIZE).height(ICON_SIZE),
            container(badge).padding(Padding { left: ICON_SIZE - 12.0, top: ICON_SIZE - 12.0, ..Padding::ZERO })
        ]
        .width(ICON_SIZE + 3.0)
        .height(ICON_SIZE + 3.0)
        .into()
    } else if let Some(bytes) = lume_ui::lume_icons::svg_for_class(&n.app.key)
        .or_else(|| lume_ui::lume_icons::svg_for_class(&n.app_name))
    {
        container(svg(svg::Handle::from_memory(bytes)).width(ICON_SIZE).height(ICON_SIZE))
            .width(ICON_SIZE)
            .height(ICON_SIZE)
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
        let size = if symbolic { ICON_INNER } else { ICON_SIZE };
        let tint = if failed || system { Color::WHITE } else { look.fg };
        let icon = if icon_file(&gname).is_some() {
            app_icon(&gname, size, tint)
        } else {
            glyph("bell_fill", ICON_INNER, tint)
        };
        if kit::nevoa() {
            // What failed is said in words; its icon is as the others'.
            let fill = if system && !failed { Some(look.accent) } else { plate.map(|_| look.control.fill_2) };
            let ink = if system && !failed { look.control.on_accent } else { look.fg };
            let icon = if icon_file(&gname).is_some() { app_icon(&gname, size, ink) } else { glyph("bell_fill", ICON_INNER, ink) };
            return nevoa::icon_plate(icon, ICON_SIZE, fill.unwrap_or(Color::TRANSPARENT), icon_radius());
        }
        let slot = container(icon).center(ICON_SIZE);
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
    if kit::nevoa() {
        let (fill, ink) = nevoa::capture(look, failed);
        return nevoa::icon_plate(glyph("screenshot_monitor_filled", 17.0, ink), ICON_SIZE, fill, icon_radius());
    }
    let fill = if failed {
        look.danger
    } else {
        Color::from_rgb8(0x4A, 0x52, 0x60)
    };
    let edge = Color::from_rgba(1.0, 1.0, 1.0, 0.14);
    container(glyph("screenshot_monitor_filled", 17.0, Color::WHITE))
        .center(ICON_SIZE)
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
    if kit::nevoa() {
        return nevoa::icon_plate(glyph("circle_lefthalf_fill", 17.0, glyph_col), ICON_SIZE, fill, icon_radius());
    }
    let edge = Color::from_rgba(0.0, 0.0, 0.0, 0.14);
    container(glyph("circle_lefthalf_fill", 17.0, glyph_col))
        .center(ICON_SIZE)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: ICON_RADIUS.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

// ===== Zone 3: Right 42×42 Media Slot =====

fn right_color_swatch<'a, M: 'static>(fill: Color, look: &Look) -> Element<'a, M> {
    if kit::nevoa() {
        let line = look.sheet.line;
        return container(widget::Space::new())
            .width(MEDIA_THUMB)
            .height(MEDIA_THUMB)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: icon_radius().into(), width: 1.0, color: line },
                ..Default::default()
            })))
            .into();
    }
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

/// Screenshot thumbnails, decoded once off the UI thread and shrunk to a small
/// square (as `clip_toast` does).
///
/// `Handle::from_path` on the screenshot itself made iced decode the whole
/// picture (up to 4K) on the render thread to paint a 42 px well. Worse, iced
/// drops every image a frame did not draw from its atlas, and a collapsed
/// deck draws only its front cards, so expanding (or scrolling) a group of a
/// few dozen screenshots decoded all of them again in a single frame and froze
/// the centre. A tiny RGBA handle created once keeps a stable id and costs
/// nothing to re-upload.
pub mod shot_thumbs {
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Mutex, OnceLock};

    use cosmic::iced::runtime::image as image_cache;
    use cosmic::widget::image::Handle;
    use lume_shell_core::notifications::{Image, Notification};

    /// Thumbnail side in physical px: the 42 px well at up to 2× scale.
    const SIDE: u32 = 96;
    /// Pictures remembered (HISTORY_CAP = 50 plus headroom for active toasts
    /// and incoming bursts so rendering newest-first never cascades evictions;
    /// 96 × 96 RGBA = 36 KiB each, ~2.3 MiB max).
    pub(super) const KEEP: usize = 64;

    enum Thumb {
        Pending,
        Ready(Handle),
        Failed,
    }

    #[derive(Default)]
    pub(super) struct Cache {
        map: HashMap<PathBuf, Thumb>,
        order: VecDeque<PathBuf>,
    }

    impl Cache {
        pub(super) fn touch(&mut self, path: &Path) {
            if let Some(pos) = self.order.iter().position(|p| p.as_path() == path)
                && pos + 1 < self.order.len()
                && let Some(item) = self.order.remove(pos)
            {
                self.order.push_back(item);
            }
        }

        fn insert(&mut self, path: PathBuf, thumb: Thumb) {
            if self.map.contains_key(&path) {
                self.map.insert(path.clone(), thumb);
                self.touch(&path);
                return;
            }
            self.map.insert(path.clone(), thumb);
            self.order.push_back(path);
            while self.order.len() > KEEP {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }

        pub(super) fn prune(&mut self, live: &HashSet<PathBuf>) -> Vec<image_cache::Id> {
            let mut evicted = Vec::new();
            self.order.retain(|p| live.contains(p));
            self.map.retain(|p, slot| {
                if live.contains(p) {
                    return true;
                }
                if let Thumb::Ready(h) = slot {
                    evicted.push(h.id());
                }
                false
            });
            evicted
        }

        #[cfg(test)]
        pub(super) fn insert_ready_for_test(&mut self, path: PathBuf, handle: Handle) {
            self.insert(path, Thumb::Ready(handle));
        }

        #[cfg(test)]
        pub(super) fn hit_for_test(&mut self, path: &Path) -> bool {
            if self.map.contains_key(path) {
                self.touch(path);
                true
            } else {
                false
            }
        }

        #[cfg(test)]
        pub(super) fn len(&self) -> usize {
            self.map.len()
        }
    }

    /// Resolves the screenshot file path for a notification, if it carries one.
    pub fn path_for(n: &Notification) -> Option<PathBuf> {
        let shot_path = n.shot_path();
        if shot_path.is_empty() {
            return None;
        }
        Some(match &n.image {
            Image::File(p) => p.clone(),
            _ => PathBuf::from(shot_path.strip_prefix("file://").unwrap_or(&shot_path)),
        })
    }

    /// Drops cached thumbnails whose paths are not in `live` and returns the
    /// evicted GPU image ids so the caller can pass them to `image_cache::evict`.
    pub fn prune(live: &HashSet<PathBuf>) -> Vec<image_cache::Id> {
        let Ok(mut c) = cache().lock() else {
            return Vec::new();
        };
        c.prune(live)
    }

    fn cache() -> &'static Mutex<Cache> {
        static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
        CACHE.get_or_init(Default::default)
    }

    /// Bumped each time a thumbnail is ready, so open surfaces redraw.
    fn ready() -> &'static tokio::sync::watch::Sender<u64> {
        static READY: OnceLock<tokio::sync::watch::Sender<u64>> = OnceLock::new();
        READY.get_or_init(|| tokio::sync::watch::channel(0).0)
    }

    /// One worker decoding one picture at a time: a burst of screenshots must
    /// not take every core (nor hold dozens of 4K buffers at once).
    fn worker() -> &'static Mutex<Option<Sender<PathBuf>>> {
        static WORKER: OnceLock<Mutex<Option<Sender<PathBuf>>>> = OnceLock::new();
        WORKER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<PathBuf>();
            let spawned = std::thread::Builder::new().name("shot-thumbs".into()).spawn(move || {
                for path in rx {
                    let thumb = decode(&path).map_or(Thumb::Failed, Thumb::Ready);
                    // Only fill a slot still waiting (an evicted one stays out).
                    if let Ok(mut c) = cache().lock()
                        && let Some(slot) = c.map.get_mut(&path)
                    {
                        *slot = thumb;
                    }
                    ready().send_modify(|g| *g = g.wrapping_add(1));
                }
            });
            Mutex::new(spawned.ok().map(|_| tx))
        })
    }

    fn decode(path: &Path) -> Option<Handle> {
        let img = cosmic::iced::advanced::graphics::image::load(&Handle::from_path(path)).ok()?;
        let (w, h) = img.dimensions();
        let rgba = crate::surfaces::clip_toast::cover(img.as_raw(), w, h, SIDE)?;
        Some(Handle::from_rgba(SIDE, SIDE, rgba))
    }

    /// The thumbnail of `path`, or `None` while it is decoding (it is queued on
    /// the first call) or when the file cannot be read.
    pub fn get(path: &Path) -> Option<Handle> {
        let mut c = cache().lock().ok()?;
        match c.map.get(path) {
            Some(Thumb::Ready(h)) => {
                let h = h.clone();
                c.touch(path);
                return Some(h);
            }
            Some(Thumb::Pending | Thumb::Failed) => {
                c.touch(path);
                return None;
            }
            None => {}
        }
        let queued = worker()
            .lock()
            .ok()
            .and_then(|w| w.as_ref().map(|tx| tx.send(path.to_path_buf()).is_ok()))
            .unwrap_or(false);
        c.insert(path.to_path_buf(), if queued { Thumb::Pending } else { Thumb::Failed });
        None
    }

    /// Fires `()` whenever a queued thumbnail becomes ready.
    pub fn ready_stream() -> impl cosmic::iced::futures::Stream<Item = ()> {
        cosmic::iced::stream::channel(1, async |mut out| {
            use cosmic::iced::futures::SinkExt;
            let mut rx = ready().subscribe();
            loop {
                if rx.changed().await.is_err() || out.send(()).await.is_err() {
                    return;
                }
            }
        })
    }
}

fn right_shot_thumb<'a, M: 'static>(n: &'a Notification, shot_path: &str, look: &Look) -> Element<'a, M> {
    let path = match &n.image {
        Image::File(p) => p.clone(),
        _ => PathBuf::from(shot_path.strip_prefix("file://").unwrap_or(shot_path)),
    };
    let inner: Element<'a, M> = match shot_thumbs::get(&path) {
        Some(handle) => widget::image(handle)
            .width(MEDIA_THUMB)
            .height(MEDIA_THUMB)
            .content_fit(ContentFit::Cover)
            .border_radius([MEDIA_RADIUS; 4])
            .into(),
        None => glyph("image", 20.0, look.fg_subtle),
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

const LOOKUP_CACHE_CAP: usize = 256;

fn insert_capped<K: Eq + std::hash::Hash, V>(cache: &mut HashMap<K, V>, cap: usize, key: K, val: V) {
    if cache.len() >= cap && !cache.contains_key(&key) {
        cache.clear();
    }
    cache.insert(key, val);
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
        insert_capped(&mut c, LOOKUP_CACHE_CAP, name.to_string(), found.clone());
    }
    found
}

fn avatar(n: &Notification) -> Option<widget::Image<'static, widget::image::Handle>> {
    if !n.shot_kind().is_empty() || n.color().is_some() {
        return None;
    }
    match &n.image {
        Image::Pixels { width, height, rgba } if (*width).min(*height) as f32 >= ICON_SIZE => {
            Some(widget::image(pixels_handle(*width, *height, rgba)))
        }
        Image::File(p) if image_size(p).is_some_and(|(w, h)| w.min(h) as f32 >= ICON_SIZE) => {
            Some(widget::image(widget::image::Handle::from_path(p)))
        }
        _ => None,
    }
}

/// A sender's pixels as one handle for as long as the notification lives:
/// `from_rgba` gives a new id each time, and a view that made its own sent the
/// picture to the GPU again on every redraw.
fn pixels_handle(width: u32, height: u32, rgba: &Arc<Vec<u8>>) -> widget::image::Handle {
    thread_local! {
        static MADE: RefCell<Vec<(Weak<Vec<u8>>, widget::image::Handle)>> = const { RefCell::new(Vec::new()) };
    }
    MADE.with_borrow_mut(|made| {
        if let Some((_, handle)) = made.iter().find(|(of, _)| of.as_ptr() == Arc::as_ptr(rgba)) {
            return handle.clone();
        }
        // The address of one still held here cannot be given to another; the
        // dead go when a new one comes.
        made.retain(|(of, _)| of.strong_count() > 0);
        let handle = widget::image::Handle::from_rgba(width, height, rgba.as_ref().clone());
        made.push((Arc::downgrade(rgba), handle.clone()));
        handle
    })
}

fn image_size(p: &Path) -> Option<(u32, u32)> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<(u32, u32)>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(p) {
        return *hit;
    }
    let found = read_size(p);
    if let Ok(mut c) = cache.lock() {
        insert_capped(&mut c, LOOKUP_CACHE_CAP, p.to_path_buf(), found);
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
    fn each_of_what_is_in_use_has_a_sign_of_its_own() {
        let signs = in_use::Kind::ALL.map(in_use_symbol);
        assert!(signs.iter().all(|name| symbols::bytes(name).is_some()), "{signs:?}");
        assert!(signs[0] != signs[1] && signs[1] != signs[2] && signs[0] != signs[2]);
    }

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

    /// Opens and closes a pile on the same paragraph, as the widget tree does.
    #[test]
    fn the_lead_body_gets_its_second_line_back() {
        use cosmic::iced::advanced::text::{self, Paragraph as _, paragraph::Plain};
        type Line = Plain<<cosmic::Renderer as text::Renderer>::Paragraph>;
        let line_h = TextStyle::Callout.line_height();
        let body = "The tide table, the list of boats and what is left to load before noon. The photos from the trip are ready, sorted by day.";
        let lay = |line: &mut Line, ellipsize: Ellipsize| {
            line.update(text::Text {
                content: body,
                bounds: cosmic::iced::Size::new(320.0, 500.0),
                size: cosmic::iced::Pixels(TextStyle::Callout.size()),
                line_height: text::LineHeight::Absolute(cosmic::iced::Pixels(line_h)),
                font: Font::DEFAULT,
                align_x: text::Alignment::Default,
                align_y: cosmic::iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
                wrapping: Wrapping::Word,
                ellipsize,
            });
            line.raw().min_bounds().height
        };
        let cut = |hint: f32, nevoa: bool| Ellipsize::End(EllipsizeHeightLimit::Lines(body_lines(hint, false, nevoa)));
        for nevoa in [true, false] {
            let mut line = Line::default();
            assert_eq!(lay(&mut line, cut(1.0, nevoa)), line_h, "closed");
            assert_eq!(lay(&mut line, cut(0.9, nevoa)), if nevoa { 2.0 } else { 1.0 } * line_h, "opening");
            assert_eq!(lay(&mut line, cut(0.0, nevoa)), 2.0 * line_h, "open");
            assert!(lay(&mut line, Ellipsize::None) > 2.0 * line_h, "its chevron pressed");
            assert_eq!(lay(&mut line, cut(0.0, nevoa)), 2.0 * line_h, "pressed again");
            assert_eq!(lay(&mut line, cut(1.0, nevoa)), line_h, "closed again");
        }
    }

    /// From the first frame of the way back the words are the closed pile's,
    /// and what the second line leaves goes over to the count bit by bit.
    #[test]
    fn a_pile_that_closes_has_its_last_words_at_once() {
        for hint in [0.0, 0.3, 0.9, 1.0] {
            assert_eq!(body_lines(hint, true, true), body_lines(1.0, false, true), "{hint}");
        }
        let line = TextStyle::Callout.line_height();
        let two = [0.0, 0.3, 0.9, 1.0].map(|hint| closing_body_h(700.0, 335.0, hint));
        assert_eq!((two[0], two[3]), (2.0 * line, line));
        assert!(two.windows(2).all(|h| h[0] > h[1]), "{two:?}");
        assert_eq!(closing_body_h(200.0, 335.0, 0.0), line, "it never had a second one");
    }

    #[test]
    fn a_notification_is_now_for_its_first_minute() {
        let at = 1_000_000;
        assert!(is_now(at, at));
        assert!(is_now(at, at + NOW_MS - 1));
        assert!(!is_now(at, at + NOW_MS));
        assert!(!is_now(at, at - 1), "the clock was set back");
        // Woken for the first that turns, and not at all with none.
        let clock = at + 50_000;
        assert_eq!(next_turn([at, at + 20_000, at - NOW_MS].into_iter(), clock), Some(Duration::from_secs(10)));
        assert_eq!(next_turn([at - NOW_MS, at - 5 * NOW_MS].into_iter(), clock), None);
        assert_eq!(next_turn(std::iter::empty(), clock), None);
    }

    /// Every size of text Settings offers, with the lines of the tokens.
    #[test]
    fn the_band_holds_its_lines_at_every_text_size() {
        for half in 21..=36 {
            let size = half as f32 / 2.0;
            let line = |style: TextStyle| (style.token(lume_ui::tokens::now()).line * size / 13.0).round();
            let (title, body, count) = (line(TextStyle::Headline), line(TextStyle::Callout), line(TextStyle::Footnote));
            let band = band_for(title, body, count);
            if size <= 13.0 {
                assert_eq!(band, PILL_H, "at {size}");
            }
            let inside = band - 2.0 * MAIN_PAD_V;
            assert!(title + 2.0 + 2.0 * body <= inside, "two lines at {size}");
            assert!(title + 2.0 + body + 2.0 + count <= inside, "a line and the count at {size}");
        }
    }

    #[test]
    fn ultra_compact_footer_and_heights() {
        assert_eq!(CARD_W, 400.0);
        assert_eq!(RADIUS, 16.0);
        assert_eq!(ICON_SIZE, 34.0);
        assert_eq!(FOOTER_H, 36.0);

        let plain = Notification::default();
        assert!(!has_footer(&plain));
        assert_eq!(card_inner_height(&plain), PILL_H);
        assert_eq!(card_height(&plain), PILL_H + CLOSE_OVERHANG);

        // Browser notification with only "Settings" noise gets NO footer strip.
        let browser_noise = Notification {
            actions: vec![("default".into(), "Open".into()), ("settings".into(), "Settings".into())],
            ..Notification::default()
        };
        assert!(!has_footer(&browser_noise));
        assert_eq!(card_inner_height(&browser_noise), PILL_H);

        // Even 1 real action renders in the compact bottom footer strip.
        let single_action = Notification {
            actions: vec![("join".into(), "Join Call".into())],
            ..Notification::default()
        };
        assert!(has_footer(&single_action));
        assert_eq!(card_inner_height(&single_action), PILL_H + footer_h());
        assert_eq!(card_height(&single_action), PILL_H + footer_h() + CLOSE_OVERHANG);

        assert!(is_destructive_action("trash", "Trash"));
        assert!(is_destructive_action("del", "Lixeira"));
        assert!(is_destructive_action("remove", "Delete Message"));
        assert!(!is_destructive_action("open", "Abrir"));
        assert!(!is_destructive_action("join", "Join Call"));
    }

    #[test]
    fn lookup_cache_caps_at_limit_and_keeps_latest() {
        let mut cache = HashMap::new();
        for i in 0..(LOOKUP_CACHE_CAP + 10) {
            insert_capped(&mut cache, LOOKUP_CACHE_CAP, format!("k{i}"), i);
            assert!(cache.len() <= LOOKUP_CACHE_CAP);
        }
        assert_eq!(cache.get(&format!("k{}", LOOKUP_CACHE_CAP + 9)), Some(&(LOOKUP_CACHE_CAP + 9)));
        // Updating an existing key at the cap must not clear the map.
        let mut full = HashMap::new();
        for i in 0..LOOKUP_CACHE_CAP {
            insert_capped(&mut full, LOOKUP_CACHE_CAP, i, i);
        }
        assert_eq!(full.len(), LOOKUP_CACHE_CAP);
        insert_capped(&mut full, LOOKUP_CACHE_CAP, 0, 999);
        assert_eq!(full.len(), LOOKUP_CACHE_CAP);
        assert_eq!(full.get(&0), Some(&999));
    }

    #[test]
    fn shot_thumbs_caps_at_history_limit_and_prunes_dead_paths() {
        let mut cache = shot_thumbs::Cache::default();
        let dummy = cosmic::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        for i in 0..(shot_thumbs::KEEP + 15) {
            cache.insert_ready_for_test(PathBuf::from(format!("/tmp/shot-{i}.png")), dummy.clone());
            assert!(cache.len() <= shot_thumbs::KEEP);
        }
        assert_eq!(cache.len(), shot_thumbs::KEEP);

        // Pruning keeps only live paths and reports evicted GPU image ids.
        let live = std::collections::HashSet::from([PathBuf::from(format!("/tmp/shot-{}.png", shot_thumbs::KEEP + 14))]);
        let evicted = cache.prune(&live);
        assert_eq!(cache.len(), 1);
        assert_eq!(evicted.len(), shot_thumbs::KEEP - 1);

        // Pruning with an empty live set releases everything.
        let evicted_rest = cache.prune(&std::collections::HashSet::new());
        assert_eq!(cache.len(), 0);
        assert_eq!(evicted_rest.len(), 1);
    }

    #[test]
    fn shot_thumbs_headroom_and_lru_prevent_newest_first_cascade_evictions() {
        let mut cache = shot_thumbs::Cache::default();
        let dummy = cosmic::widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        // Notification Center renders newest (1) to oldest (50).
        for i in 1..=50 {
            cache.insert_ready_for_test(PathBuf::from(format!("/tmp/shot-{i}.png")), dummy.clone());
        }
        // A new screenshot arrives (0) and the list re-renders 0..=49: none of
        // the existing visible entries 1..=49 may be evicted.
        cache.insert_ready_for_test(PathBuf::from("/tmp/shot-0.png"), dummy.clone());
        for i in 1..=49 {
            assert!(
                cache.hit_for_test(&PathBuf::from(format!("/tmp/shot-{i}.png"))),
                "visible screenshot {i} must not be evicted by incoming screenshot 0"
            );
        }
        // Once past KEEP, LRU evicts the oldest untouched entry (50), not a touched one.
        for i in 100..(100 + shot_thumbs::KEEP - 50) {
            cache.insert_ready_for_test(PathBuf::from(format!("/tmp/extra-{i}.png")), dummy.clone());
        }
        assert!(!cache.hit_for_test(&PathBuf::from("/tmp/shot-50.png")), "untouched oldest entry should evict first");
        assert!(cache.hit_for_test(&PathBuf::from("/tmp/shot-1.png")), "recently rendered entry must stay warm");
    }
}
