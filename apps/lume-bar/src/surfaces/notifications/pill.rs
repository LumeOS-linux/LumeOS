//! One notification as a card (components/NotificationPill.qml), shared by
//! the toasts and the notification centre's history.
//!
//! Anatomy, left to right: the app's own icon in a 38 px slot (the shell's
//! own `System` voice gets the accent disc; a sender picture at least as big
//! as the slot replaces the icon, with a small app badge on its corner), the
//! title with the arrival time inline, the body on up to two lines, and a
//! right slot: the group count or the expand chevron, then the close button,
//! always there at the right edge (nothing moves on hover).
//!
//! A FIXED height while collapsed (64): the toast stack and the history lay
//! their rows out from the model. Expanded (history only), the card grows to
//! its full body.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Font, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, container, mouse_area, svg, text};
use lume_shell_core::icons;
use lume_shell_core::notifications::{Image, Notification, Urgency, apps};

use crate::{Look, symbols};

pub const PILL_H: f32 = 64.0;
pub const RADIUS: f32 = 16.0;
const ICON: f32 = 38.0;
const ICON_X: f32 = 13.0;
const ICON_INNER: f32 = 22.0;
const TEXT_GAP: f32 = 11.0;
const RIGHT_SLOT: f32 = 40.0;
const PAD_RIGHT: f32 = 12.0;
/// Room the count / chevron takes left of the close button.
const SLOT_RESERVE: f32 = 34.0;
pub const PEEK_H: f32 = 6.0;
pub const PEEK_INSET: f32 = 12.0;
const SHOT_WELL_X: f32 = 10.0;
const SHOT_WELL_W: f32 = 64.0;
const SHOT_WELL_H: f32 = 44.0;
const MONO_FAMILY: &str = "JetBrainsMono Nerd Font";

/// The card's colours, by role, from the shared palette.
#[derive(Debug, Clone, Copy)]
pub struct Tokens {
    /// ccCardBg: a history row on the centre's panel.
    #[allow(dead_code)]
    pub row_bg: Color,
    /// notifToastBg = ccPanelBg: a toast on the desktop.
    pub toast_bg: Color,
    /// rowHoverBg: the veil over a hovered history row.
    pub hover: Color,
    pub chevron: Color,
    pub chevron_pressed: Color,
    /// notifPeekBg: the card peeking under a grouped one.
    pub peek: Color,
    pub accent_outline: Color,
}

impl Tokens {
    /// The shared palette's (Theme.qml's tokens, both modes).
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
    /// Notifications in its group (the count shows past 1).
    pub count: usize,
    pub expanded: bool,
    /// The body needs more than two lines: a chevron expands it.
    pub can_expand: bool,
    pub bg: Color,
    pub hovered: bool,
    /// Paint `Tokens::hover` over the card while hovered (history rows).
    pub hover_veil: bool,
    /// Colour format just copied on this card ("HEX", "RGB", or "HSL").
    pub color_copied: Option<&'static str>,
}

/// The card's messages.
pub struct Msgs<M> {
    pub activate: M,
    pub dismiss: M,
    /// The count (expand the group) or the chevron (expand the body).
    pub slot: Option<M>,
    pub enter: M,
    pub exit: M,
    /// Colour picker: copy the clicked format ("HEX" | "RGB" | "HSL") and its text.
    pub copy: Option<Box<dyn Fn(&'static str, String) -> M>>,
    /// Screenshot: one of the action buttons ("annotate" | "open" | "folder" | "trash").
    pub shot: Option<Box<dyn Fn(&'static str) -> M>>,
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
    // Out of the bar's cgroup: a restart of the bar keeps what it opened and
    // what wl-copy serves.
    lume_shell_core::detached::launch(program, args);
}

pub fn pill<'a, M: Clone + 'static>(n: &'a Notification, look: &Look, t: &Tokens, o: Opts, m: Msgs<M>) -> Element<'a, M> {
    let slot_count = o.count > 1;
    let color = n.color().and_then(|hex| parse_hex(&hex).map(|rgb| (hex, rgb)));
    let shot_path = n.shot_path();
    let shot_image = color.is_none() && !shot_path.is_empty();
    let expanded = o.expanded && color.is_none() && !shot_image;
    let slot_chevron = !slot_count && (o.can_expand || expanded);

    let (left, texts): (Element<'a, M>, Element<'a, M>) = if let Some((hex, (r, g, b))) = color {
        let swatch = container(color_swatch(Color::from_rgb8(r, g, b), look.fg))
            .padding(Padding { left: ICON_X, right: TEXT_GAP, ..Padding::ZERO });
        let body = color_body(n, hex, (r, g, b), look, t, o.color_copied, m.copy.as_deref());
        (swatch.into(), body)
    } else if shot_image {
        let well = container(shot_well(n, shot_path, look, t))
            .padding(Padding { left: SHOT_WELL_X, right: SHOT_WELL_X, ..Padding::ZERO });
        let body = shot_body(n, look, t, m.shot.as_deref());
        (well.into(), body)
    } else {
        let icon = container(icon_slot(n, look, t, o.bg)).padding(Padding { left: ICON_X, right: TEXT_GAP, ..Padding::ZERO });
        let title = text(apps::title(n))
            .size(13.5)
            .font(cosmic::font::semibold())
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(if shot_failed(n) { look.danger } else { look.fg }));
        let time = text(time_text(n.received_at)).size(11).class(cosmic::style::Text::Color(look.fg_subtle));
        let mut head_items: Vec<Element<'a, M>> = vec![
            container(title).width(Length::Fill).clip(true).into(),
        ];
        if slot_count {
            let c = if o.count > 99 { "99+".to_string() } else { o.count.to_string() };
            let badge_bg = look.glyph_bg;
            let badge_edge = look.card.edge;
            let badge = container(
                text(c)
                    .size(10.5)
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([1.0, 6.0])
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(badge_bg)),
                border: Border { radius: 9.0.into(), width: 1.0, color: badge_edge },
                ..Default::default()
            })));
            let badge: Element<'a, M> = match m.slot.clone() {
                Some(msg) => mouse_area(badge)
                    .interaction(cosmic::iced::mouse::Interaction::Pointer)
                    .on_press(msg)
                    .into(),
                None => badge.into(),
            };
            head_items.push(badge);
        }
        head_items.push(time.into());
        let title_row = widget::row::with_children(head_items)
            .spacing(6)
            .align_y(Alignment::Center);

        let mut col: Vec<Element<'a, M>> = vec![title_row.into()];
        let body = apps::plain_body(n);
        if !body.is_empty() {
            let b = text(body)
                .size(12)
                .wrapping(cosmic::iced::widget::text::Wrapping::Word)
                .class(cosmic::style::Text::Color(look.fg_subtle));
            let b = if expanded { b } else { b.ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2))) };
            col.push(b.width(Length::Fill).into());
        }
        let texts = widget::column::with_children(col).spacing(2).width(Length::Fill);
        let texts: Element<'a, M> = if expanded {
            container(texts).padding(Padding { top: 12.0, bottom: 14.0, ..Padding::ZERO }).into()
        } else {
            container(texts).height(PILL_H).align_y(Alignment::Center).into()
        };
        (icon.into(), texts)
    };

    let mut row: Vec<Element<'a, M>> = vec![left, container(texts).width(Length::Fill).into()];
    if slot_chevron {
        let inner: Element<'a, M> = glyph(if expanded { "chevron_up" } else { "chevron_down" }, 16.0, look.fg_subtle);
        let area = container(inner).width(SLOT_RESERVE).height(PILL_H).align_x(Alignment::Center).align_y(Alignment::Center);
        row.push(match m.slot.clone() {
            Some(msg) => mouse_area(area).on_press(msg).into(),
            None => area.into(),
        });
    }
    if o.hovered {
        row.push(
            container(round_button("xmark", 12.0, look.fg, t, m.dismiss.clone()))
                .width(RIGHT_SLOT)
                .height(PILL_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into(),
        );
    }
    let content = widget::row::with_children(row)
        .align_y(Alignment::Start)
        .padding(Padding { right: PAD_RIGHT, ..Padding::ZERO });

    let bg = o.bg;
    let veil = (o.hovered && o.hover_veil).then_some(t.hover);
    let edge = look.card.edge;
    let shadow = Shadow { color: look.card.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 };
    // Never `.clip(true)` on the shadowed container itself: iced clips the
    // container's own shadow to its rectangular box when `clip` is set.
    let inner = container(content)
        .width(Length::Fill)
        .height(if expanded { Length::Shrink } else { Length::Fixed(PILL_H) })
        .clip(true);
    let card = container(inner)
        .width(Length::Fill)
        .height(if expanded { Length::Shrink } else { Length::Fixed(PILL_H) })
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(veil.map_or(bg, |v| over(bg, v)))),
            border: Border { radius: RADIUS.into(), width: 1.0, color: edge },
            shadow,
            ..Default::default()
        })));
    mouse_area(card).on_press(m.activate).on_enter(m.enter).on_exit(m.exit).into()
}

/// The card peeking under a grouped one: only its bottom sliver shows.
/// `card` with the group's next card peeking `h` px under it
/// (NotificationPill's stack): a whole card, inset PEEK_INSET a side and
/// pushed down `h`, behind the front one, so its bottom corners keep the
/// card's curve.
pub fn with_peek<'a, M: 'a>(card: Element<'a, M>, t: &Tokens, look: &Look, h: f32) -> Element<'a, M> {
    if h < 0.5 {
        return card;
    }
    let (color, edge) = (t.peek, look.card.edge);
    let back = container(widget::Space::new().width(Length::Fill).height(PILL_H))
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: RADIUS.into(), width: 1.0, color: edge },
            ..Default::default()
        })));
    let back = container(back).padding(Padding { top: h, left: PEEK_INSET, right: PEEK_INSET, bottom: 0.0 }).width(Length::Fill);
    cosmic::iced::widget::Stack::with_children(vec![back.into(), card]).width(Length::Fill).into()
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

/// The shell's own voice (battery, disk, screenshot results): the accent disc.
fn is_system(n: &Notification) -> bool {
    n.app_name == "System" || !n.shot_kind().is_empty()
}

/// "14:32" today, "dd/MM HH:mm" another day.
pub fn time_text(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    if at.date_naive() == Local::now().date_naive() { at.format("%H:%M").to_string() } else { at.format("%d/%m %H:%M").to_string() }
}

pub fn glyph<M: 'static>(name: &'static str, size: f32, color: Color) -> Element<'static, M> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// A 24 px round button (the close button, the header's).
pub fn round_button<M: Clone + 'static>(name: &'static str, size: f32, color: Color, t: &Tokens, msg: M) -> Element<'static, M> {
    let rest = Color { a: t.chevron.a * 0.6, ..t.chevron };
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

// ===== the icon slot =====

fn icon_slot<'a, M: 'static>(n: &'a Notification, look: &Look, t: &Tokens, bg: Color) -> Element<'a, M> {
    if let Some(avatar) = avatar(n) {
        let badge = app_icon(&n.app.icon, 12.0, look.fg);
        let badge_bg = Color { a: 1.0, ..bg };
        let badge = container(badge).center(16).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(badge_bg)),
            border: Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        })));
        let pic = avatar.width(ICON).height(ICON).content_fit(ContentFit::Cover).border_radius([ICON / 2.0; 4]);
        return container(cosmic::iced::widget::stack![
            pic,
            container(badge).padding(Padding { left: ICON - 12.0, top: ICON - 12.0, ..Padding::ZERO })
        ])
        .width(ICON)
        .height(PILL_H)
        .align_y(Alignment::Center)
        .into();
    }
    let system = is_system(n);
    let failed = shot_failed(n);
    // Bespoke LumeOS squircle SVG for native apps when available.
    if let Some(bytes) = lume_ui::lume_icons::svg_for_class(&n.app.key)
        .or_else(|| lume_ui::lume_icons::svg_for_class(&n.app_name))
    {
        let sq = svg(svg::Handle::from_memory(bytes)).width(ICON).height(ICON);
        return container(sq).height(PILL_H).align_y(Alignment::Center).into();
    }
    let gname = glyph_name(n);
    let symbolic = gname.ends_with("-symbolic") || system || failed;
    let plate = if failed {
        Some((look.danger, look.danger))
    } else if system {
        Some((look.accent, t.accent_outline))
    } else if symbolic {
        Some((look.glyph_bg, look.card.edge))
    } else {
        None
    };
    let size = if symbolic { ICON_INNER } else { ICON };
    let tint = if failed || system { Color::WHITE } else { look.fg };
    let icon = app_icon(&gname, size, tint);
    let slot = container(icon).center(ICON);
    let slot: Element<'a, M> = match plate {
        Some((fill, edge)) => slot
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: 10.0.into(), width: 1.0, color: edge },
                ..Default::default()
            })))
            .into(),
        None => slot
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                border: Border { radius: 10.0.into(), ..Default::default() },
                ..Default::default()
            })))
            .into(),
    };
    container(slot).height(PILL_H).align_y(Alignment::Center).into()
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

/// An `Icon=` value (theme name or path) drawn `size` px; a symbolic one is
/// tinted `tint` (white on the accent disc).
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

/// Theme lookups are file probes: cached per name.
fn icon_file(name: &str) -> Option<PathBuf> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(name) {
        return hit.clone();
    }
    let found = if name.starts_with('/') { Some(PathBuf::from(name)).filter(|p| p.exists()) } else { icons::lookup(name) };
    if let Ok(mut c) = cache.lock() {
        c.insert(name.to_string(), found.clone());
    }
    found
}

/// The sender's picture, when it is at least as big as the slot: a Chrome
/// favicon (~22 px) upscaled would be mush, the app icon wins.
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

/// A PNG's or JPEG's pixel size from its header (cached per path).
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

// ===== colour picker variant =====

fn mono_font() -> Font {
    Font::with_name(MONO_FAMILY)
}

fn mono_semibold() -> Font {
    Font { weight: cosmic::iced::font::Weight::Semibold, ..mono_font() }
}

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

/// Matches QML `colorHsl`: a grey has hue 0, and 359.6 rounds to 0 (not 360).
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

/// Circle swatch in the icon slot: 1 px hairline in fg@0.18, inner 1 px ring in white@0.22.
fn color_swatch<'a, M: 'static>(fill: Color, fg: Color) -> Element<'a, M> {
    let outer_border = Color { a: 0.18, ..fg };
    let inner_border = Color::from_rgba(1.0, 1.0, 1.0, 0.22);
    let inner = container(widget::Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: None,
            border: Border { radius: ((ICON - 2.0) / 2.0).into(), width: 1.0, color: inner_border },
            ..Default::default()
        })));
    let swatch = container(inner)
        .width(ICON)
        .height(ICON)
        .padding(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: (ICON / 2.0).into(), width: 1.0, color: outer_border },
            ..Default::default()
        })));
    container(swatch).height(PILL_H).align_y(Alignment::Center).into()
}

fn color_body<'a, M: Clone + 'static>(
    n: &'a Notification,
    hex: String,
    (r, g, b): (u8, u8, u8),
    look: &Look,
    t: &Tokens,
    copied: Option<&'static str>,
    copy: Option<&dyn Fn(&'static str, String) -> M>,
) -> Element<'a, M> {
    let rgb = color_rgb(r, g, b);
    let hsl = color_hsl(r, g, b);
    let status = match copied {
        None => apps::plain_body(n),
        Some("HEX") => "Copied".to_string(),
        Some(fmt) => format!("Copied as {fmt}"),
    };

    let title_txt = text(hex.clone())
        .size(13)
        .font(mono_semibold())
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.fg));
    let title: Element<'a, M> = match copy.map(|f| f("HEX", hex)) {
        Some(msg) => mouse_area(container(title_txt).width(Length::Shrink).max_width(1000.0)).on_press(msg).into(),
        None => container(title_txt).width(Length::Shrink).max_width(1000.0).into(),
    };
    let status_txt = text(status)
        .size(11)
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.fg_subtle));
    let title_row = container(
        widget::row::with_children(vec![title, status_txt.into()])
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .height(22.0)
    .align_y(Alignment::Start);

    // Display chips without spaces so both fit side by side; copy with spaces.
    let chips = widget::row::with_children(vec![
        color_chip(
            rgb.replace(' ', ""),
            if copied == Some("RGB") { look.fg } else { look.fg_subtle },
            t,
            copy.map(|f| f("RGB", rgb)),
        ),
        color_chip(
            hsl.replace(' ', ""),
            if copied == Some("HSL") { look.fg } else { look.fg_subtle },
            t,
            copy.map(|f| f("HSL", hsl)),
        ),
    ])
    .spacing(5)
    .align_y(Alignment::Center);

    container(widget::column::with_children(vec![title_row.into(), chips.into()]).width(Length::Fill))
        .padding(Padding { top: 11.0, ..Padding::ZERO })
        .height(PILL_H)
        .into()
}

fn color_chip<M: Clone + 'static>(label: String, fg: Color, t: &Tokens, msg: Option<M>) -> Element<'static, M> {
    let rest = Color { a: t.chevron.a * 0.6, ..t.chevron };
    let (hover, pressed) = (t.chevron, t.chevron_pressed);
    let txt = text(label)
        .size(11)
        .font(mono_font())
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .class(cosmic::style::Text::Color(fg));
    let content = container(txt).height(20).padding([0.0, 5.0]).align_y(Alignment::Center);
    widget::button::custom(content)
        .padding(0)
        .height(20)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| chip_style(rest)),
            disabled: Box::new(move |_| chip_style(rest)),
            hovered: Box::new(move |_, _| chip_style(hover)),
            pressed: Box::new(move |_, _| chip_style(pressed)),
        })
        .on_press_maybe(msg)
        .into()
}

fn chip_style(bg: Color) -> cosmic::widget::button::Style {
    cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: 10.0.into(),
        ..Default::default()
    }
}

// ===== screenshot variant =====

pub(crate) fn shot_file_path(n: &Notification) -> PathBuf {
    match &n.image {
        Image::File(p) => p.clone(),
        _ => {
            let raw = n.shot_path();
            PathBuf::from(raw.strip_prefix("file://").unwrap_or(raw))
        }
    }
}

/// 64x44 thumbnail well at x=10, concentric radius (RADIUS - 10), keeping aspect without upscaling.
fn shot_well<'a, M: 'static>(n: &'a Notification, shot_path: &str, look: &Look, _t: &Tokens) -> Element<'a, M> {
    let path = match &n.image {
        Image::File(p) => p.clone(),
        _ => PathBuf::from(shot_path.strip_prefix("file://").unwrap_or(shot_path)),
    };
    let inner: Element<'a, M> = if path.is_file() {
        widget::image(widget::image::Handle::from_path(path))
            .width(SHOT_WELL_W)
            .height(SHOT_WELL_H)
            .content_fit(ContentFit::Cover)
            .border_radius([8.0; 4])
            .into()
    } else {
        glyph("image", 20.0, look.fg_subtle)
    };
    let well_bg = look.glyph_bg;
    let well_edge = look.card.edge;
    let well = container(inner)
        .width(SHOT_WELL_W)
        .height(SHOT_WELL_H)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(well_bg)),
            border: Border { radius: 8.0.into(), width: 1.0, color: well_edge },
            ..Default::default()
        })));
    container(well).height(PILL_H).align_y(Alignment::Center).into()
}

fn shot_body<'a, M: Clone + 'static>(
    n: &'a Notification,
    look: &Look,
    t: &Tokens,
    shot: Option<&dyn Fn(&'static str) -> M>,
) -> Element<'a, M> {
    let title = text(apps::title(n))
        .size(13)
        .font(cosmic::font::semibold())
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(if shot_failed(n) { look.danger } else { look.fg }));
    let time = text(time_text(n.received_at)).size(10).class(cosmic::style::Text::Color(look.fg_subtle));
    let title_row = container(
        widget::row::with_children(vec![
            container(title).width(Length::Shrink).max_width(1000.0).into(),
            time.into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .height(20.0)
    .align_y(Alignment::Start);

    let body_txt = text(apps::plain_body(n))
        .size(12)
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.fg))
        .width(Length::Fill);

    let mut btns: Vec<Element<'a, M>> = vec![
        shot_button("edit", look.fg, t, shot.map(|f| f("annotate"))),
        shot_button("open_in_new", look.fg, t, shot.map(|f| f("open"))),
    ];
    if n.shot_saved() {
        btns.push(shot_button("folder_open", look.fg, t, shot.map(|f| f("folder"))));
        btns.push(shot_button("delete", look.danger, t, shot.map(|f| f("trash"))));
    }
    let buttons = widget::row::with_children(btns).spacing(2).align_y(Alignment::Center);
    let shot_row = widget::row::with_children(vec![body_txt.into(), buttons.into()])
        .spacing(6)
        .height(24.0)
        .align_y(Alignment::Center);

    container(widget::column::with_children(vec![title_row.into(), shot_row.into()]).width(Length::Fill))
        .padding(Padding { top: 10.0, ..Padding::ZERO })
        .height(PILL_H)
        .into()
}

fn shot_button<M: Clone + 'static>(name: &'static str, color: Color, t: &Tokens, msg: Option<M>) -> Element<'static, M> {
    let (hover, pressed) = (t.chevron, t.chevron_pressed);
    widget::button::custom(container(glyph(name, 16.0, color)).center(24))
        .padding(0)
        .width(24)
        .height(24)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| round_style(Color::TRANSPARENT)),
            disabled: Box::new(move |_| round_style(Color::TRANSPARENT)),
            hovered: Box::new(move |_, _| round_style(hover)),
            pressed: Box::new(move |_, _| round_style(pressed)),
        })
        .on_press_maybe(msg)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_and_hsl_match_qml() {
        assert_eq!(parse_hex("#123456"), Some((0x12, 0x34, 0x56)));
        assert_eq!(color_rgb(0x12, 0x34, 0x56), "rgb(18, 52, 86)");
        assert_eq!(color_hsl(0x12, 0x34, 0x56), "hsl(210, 65%, 20%)");
        // Grey has hue 0.
        assert_eq!(color_hsl(128, 128, 128), "hsl(0, 0%, 50%)");
        assert_eq!(color_hsl(0, 0, 0), "hsl(0, 0%, 0%)");
        assert_eq!(color_hsl(255, 255, 255), "hsl(0, 0%, 100%)");
        // Hue 359.76 rounds to 0, not 360.
        assert_eq!(color_hsl(255, 0, 1), "hsl(0, 100%, 50%)");
        assert_eq!(color_hsl(0, 255, 0), "hsl(120, 100%, 50%)");
        assert_eq!(color_hsl(0, 0, 255), "hsl(240, 100%, 50%)");
    }
}
