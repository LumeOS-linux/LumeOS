// SPDX-License-Identifier: GPL-3.0-only
//! LumeOS Image Viewer window: floating pill header bar, calm obsidian/porcelain
//! canvas stage (pure black in fullscreen), grouped LumeOS properties inspector,
//! crisp SF-Symbol popover menu, and floating pill toast.

use cosmic::iced::font::Weight;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector, mouse};
use cosmic::{Element, widget};
use lume_ui::symbol::{Symbol, sym, symbol};

use crate::{App, Message, actions, props, stage};

/// The strip's height (`lume_ui::framed`): the lights sit in its middle.
pub const STRIP_H: f32 = lume_ui::framed::STRIP_H;
/// Between the strip's groups.
const ROW_GAP: f32 = 12.0;
/// The lights' room in the row: the ‹ › capsule starts at `framed::START_X`.
const LIGHTS_SLOT: f32 = lume_ui::framed::START_X - lume_ui::framed::LEFT - ROW_GAP;
/// A capsule (‹ ›, zoom) and a round button (info, ⋯): their height and
/// the capsule's inner padding, a capsule button's width, the gap between
/// two of them, and the zoom's percent label.
const PILL_H: f32 = lume_ui::glass::CAPSULE_H;
const PILL_PAD: f32 = 3.0;
const PILL_BTN_W: f32 = 26.0;
const PILL_GAP: f32 = 1.0;
const ZOOM_LABEL_W: f32 = 50.0;
const ROUND_W: f32 = PILL_H;
/// Between the controls at the strip's right end.
const END_GAP: f32 = 6.0;
/// The narrowest the window can be.
pub const MIN_WIDTH: f32 = 360.0;
/// What the title keeps at least, beside the controls: an ellipsized name
/// and the counter.
const TITLE_MIN: f32 = 80.0;
/// The menu card: under the ⋯ by this much, or this far in from the
/// corner in full screen (no strip, no ⋯ there).
const MENU_GAP: f32 = 6.0;
const MENU_INSET: f32 = 12.0;

fn nav_w() -> f32 {
    2.0 * PILL_PAD + 2.0 * PILL_BTN_W + PILL_GAP
}

fn zoom_w() -> f32 {
    2.0 * PILL_PAD + 2.0 * PILL_BTN_W + ZOOM_LABEL_W + 2.0 * PILL_GAP
}

/// The right end: [zoom,] info, ⋯ and the window menu's `⌄`.
fn end_w(zoom: bool) -> f32 {
    let zoom = if zoom { zoom_w() + END_GAP } else { 0.0 };
    zoom + ROUND_W + END_GAP + ROUND_W + END_GAP + lume_ui::framed::WINDOW_MENU_W
}

/// Everything in the strip but the title.
fn fixed_w(zoom: bool) -> f32 {
    lume_ui::framed::START_X + nav_w() + ROW_GAP + ROW_GAP + end_w(zoom) + lume_ui::framed::END
}

/// Whether the zoom capsule fits at this window width (0: not known yet).
/// Below it the title keeps its room; −, + and the percent stay on the keys.
pub fn shows_zoom(width: f32) -> bool {
    width <= 0.0 || width >= fixed_w(true) + TITLE_MIN
}

/// The menu card's top and right, from the window's corner.
fn menu_anchor(fullscreen: bool) -> (f32, f32) {
    if fullscreen {
        (MENU_INSET, MENU_INSET)
    } else {
        // Under the ⋯: the `⌄` and a gap right of it.
        (STRIP_H + MENU_GAP, lume_ui::framed::END + lume_ui::framed::WINDOW_MENU_W + END_GAP)
    }
}

/// Cohesive LumeOS color palette for the Image Viewer (matching lume-settings,
/// lume-files, and lume-term).
#[derive(Clone, Copy, Debug)]
pub struct ViewerLook {
    pub dark: bool,
    pub accent: Color,
    pub stage_bg: Color,
    pub header_bg: Color,
    pub sidebar_bg: Color,
    pub card_bg: Color,
    pub pill_bg: Color,
    pub pill_edge: Color,
    pub divider: Color,
    pub hover_bg: Color,
    pub pressed_bg: Color,
    pub fg: Color,
    pub fg_subtle: Color,
    pub danger: Color,
    pub shadow: Color,
}

impl ViewerLook {
    pub fn from_palette(p: &lume_ui::palette::Palette, fullscreen: bool) -> Self {
        let dark = p.dark;
        let accent = p.accent;
        if dark {
            Self {
                dark,
                accent,
                stage_bg: if fullscreen { Color::BLACK } else { Color::from_rgb8(0x13, 0x15, 0x1B) },
                header_bg: Color::from_rgb8(0x1B, 0x1D, 0x24),
                sidebar_bg: Color::from_rgb8(0x1E, 0x20, 0x28),
                card_bg: Color::from_rgb8(0x21, 0x23, 0x2B),
                pill_bg: Color::from_rgb8(0x25, 0x28, 0x32),
                pill_edge: Color::from_rgba(1.0, 1.0, 1.0, 0.10),
                divider: Color::from_rgba(1.0, 1.0, 1.0, 0.08),
                hover_bg: Color::from_rgba(1.0, 1.0, 1.0, 0.09),
                pressed_bg: Color::from_rgba(1.0, 1.0, 1.0, 0.15),
                fg: Color::from_rgb8(0xF6, 0xF8, 0xFC),
                fg_subtle: Color::from_rgb8(0x95, 0x9D, 0xAC),
                danger: Color::from_rgb8(0xFF, 0x69, 0x61),
                shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.34),
            }
        } else {
            Self {
                dark,
                accent,
                stage_bg: if fullscreen { Color::BLACK } else { Color::from_rgb8(0xF5, 0xF7, 0xFB) },
                header_bg: Color::from_rgb8(0xEE, 0xF2, 0xF8),
                sidebar_bg: Color::from_rgb8(0xEB, 0xF0, 0xF7),
                card_bg: Color::WHITE,
                pill_bg: Color::WHITE,
                pill_edge: Color::from_rgba(0.059, 0.090, 0.165, 0.10),
                divider: Color::from_rgba(0.059, 0.090, 0.165, 0.08),
                hover_bg: Color::from_rgba(0.059, 0.090, 0.165, 0.06),
                pressed_bg: Color::from_rgba(0.059, 0.090, 0.165, 0.11),
                fg: Color::from_rgb8(0x14, 0x17, 0x1F),
                fg_subtle: Color::from_rgb8(0x5E, 0x64, 0x70),
                danger: Color::from_rgb8(0xD9, 0x30, 0x25),
                shadow: Color::from_rgba(0.059, 0.090, 0.165, 0.10),
            }
        }
    }

    pub fn accent_fill(&self) -> Color {
        Color { a: if self.dark { 0.22 } else { 0.14 }, ..self.accent }
    }
}

pub fn fill_color(color: Color, fg: Color) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
        background: Some(Background::Color(color)),
        text_color: Some(fg),
        icon_color: Some(fg),
        ..Default::default()
    }))
}

pub fn hairline(color: Color, width: Length, height: Length) -> Element<'static, Message> {
    widget::container(widget::Space::new())
        .width(width)
        .height(height)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(color)),
            ..Default::default()
        })))
        .into()
}

/// Floating LumeOS pill capsule (matching `lume-settings` & `lume-files` `.nav-group`).
fn pill_capsule<'a>(content: Element<'a, Message>, look: ViewerLook) -> Element<'a, Message> {
    let capsule = widget::container(content)
        .height(PILL_H)
        .padding([0.0, PILL_PAD])
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(look.pill_bg)),
            border: Border { radius: 15.0.into(), width: 1.0, color: look.pill_edge },
            shadow: Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, if look.dark { 0.28 } else { 0.07 }),
                offset: Vector::new(0.0, 2.0),
                blur_radius: 6.0,
            },
            ..Default::default()
        })));
    // A press on the capsule is its own (an arrow that is off, the edge, the
    // gap): it must not move the window.
    widget::mouse_area(capsule).on_press(Message::Nop).into()
}

/// Crisp SF-Symbol icon button inside a LumeOS pill capsule.
fn pill_icon_btn<'a>(
    s: Symbol,
    size: f32,
    on_press: Option<Message>,
    active: bool,
    look: ViewerLook,
) -> Element<'a, Message> {
    let fg = if on_press.is_none() {
        Color { a: 0.30, ..look.fg }
    } else if active {
        look.accent
    } else {
        look.fg
    };
    let rest_bg = active.then(|| look.accent_fill());
    let glyph = widget::container(symbol(s, size, Weight::Semibold).class(cosmic::style::Text::Color(fg)))
        .width(PILL_BTN_W)
        .height(24)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    if let Some(msg) = on_press {
        widget::button::custom(glyph)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = rest_bg.map(Background::Color);
                    st.border_radius = 12.0.into();
                    st
                }),
                disabled: Box::new(|_| widget::button::Style::new()),
                hovered: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = Some(Background::Color(if active { look.accent_fill() } else { look.hover_bg }));
                    st.border_radius = 12.0.into();
                    st
                }),
                pressed: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = Some(Background::Color(look.pressed_bg));
                    st.border_radius = 12.0.into();
                    st
                }),
            })
            .on_press(msg)
            .into()
    } else {
        glyph.into()
    }
}

/// Standalone circular LumeOS header button (Info, Menu).
fn circle_pill_btn<'a>(s: Symbol, size: f32, active: bool, msg: Message, look: ViewerLook) -> Element<'a, Message> {
    let fg = if active { look.accent } else { look.fg };
    let bg = if active { look.accent_fill() } else { look.pill_bg };
    let edge = if active { Color { a: 0.40, ..look.accent } } else { look.pill_edge };
    let glyph = widget::container(symbol(s, size, Weight::Semibold).class(cosmic::style::Text::Color(fg)))
        .width(ROUND_W)
        .height(ROUND_W)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    widget::button::custom(glyph)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut st = widget::button::Style::new();
                st.background = Some(Background::Color(bg));
                st.border_radius = 15.0.into();
                st.border_width = 1.0;
                st.border_color = edge;
                st
            }),
            disabled: Box::new(|_| widget::button::Style::new()),
            hovered: Box::new(move |_, _| {
                let mut st = widget::button::Style::new();
                st.background = Some(Background::Color(if active {
                    look.accent_fill()
                } else if look.dark {
                    Color::from_rgb8(0x2F, 0x33, 0x40)
                } else {
                    Color::from_rgb8(0xF1, 0xF4, 0xFA)
                }));
                st.border_radius = 15.0.into();
                st.border_width = 1.0;
                st.border_color = edge;
                st
            }),
            pressed: Box::new(move |_, _| {
                let mut st = widget::button::Style::new();
                st.background = Some(Background::Color(look.pressed_bg));
                st.border_radius = 15.0.into();
                st.border_width = 1.0;
                st.border_color = edge;
                st
            }),
        })
        .on_press(msg)
        .into()
}

fn header(app: &App, look: ViewerLook) -> Element<'_, Message> {
    let idx = app.nav.index();
    let total = app.nav.images().len();
    let has_image = app.viewport.image().is_some();

    let nav = pill_capsule(
        widget::row::with_children(vec![
            pill_icon_btn(sym::CHEVRON_LEFT, 11.5, idx.is_some_and(|i| i > 0).then_some(Message::Prev), false, look),
            pill_icon_btn(
                sym::CHEVRON_RIGHT,
                11.5,
                idx.is_some_and(|i| i + 1 < total).then_some(Message::Next),
                false,
                look,
            ),
        ])
        .spacing(PILL_GAP)
        .align_y(Alignment::Center)
        .into(),
        look,
    );

    let mut title_row = widget::row::with_capacity(2)
        .push(
            widget::text(app.title())
                .size(lume_ui::text::px(13.5))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                // A long name gives way to the controls, as the unified toolbar's title.
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .spacing(8)
        .align_y(Alignment::Center);

    if let Some(i) = idx
        && total > 1
    {
        let badge_bg = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.08)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.07)
        };
        let badge = widget::container(
            widget::text(format!("{} / {total}", i + 1))
                .size(lume_ui::text::px(11.5))
                .font(cosmic::font::Font { weight: Weight::Medium, ..cosmic::font::default() })
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        )
        .padding([2, 8])
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(badge_bg)),
            border: Border { radius: 9.0.into(), ..Default::default() },
            ..Default::default()
        })));
        title_row = title_row.push(badge);
    }

    let center = widget::container(title_row)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .clip(true);

    // Zoom pill capsule: −  100%  +
    let percent = format!("{:.0}%", app.percent());
    let zoom_fg = if has_image { look.fg } else { Color { a: 0.30, ..look.fg } };
    let zoom_btn_content = widget::container(
        widget::text(percent)
            .size(lume_ui::text::px(12.0))
            .font(cosmic::font::Font { weight: Weight::Medium, ..cosmic::font::default() })
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(zoom_fg)),
    )
    .width(ZOOM_LABEL_W)
    .height(24)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);
    let zoom_label: Element<'_, Message> = if has_image {
        widget::button::custom(zoom_btn_content)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(|_, _| widget::button::Style::new()),
                disabled: Box::new(|_| widget::button::Style::new()),
                hovered: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = Some(Background::Color(look.hover_bg));
                    st.border_radius = 12.0.into();
                    st
                }),
                pressed: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = Some(Background::Color(look.pressed_bg));
                    st.border_radius = 12.0.into();
                    st
                }),
            })
            .on_press(Message::ZoomToggle)
            .into()
    } else {
        zoom_btn_content.into()
    };

    let zoom_pill = pill_capsule(
        widget::row::with_children(vec![
            pill_icon_btn(sym::MINUS, 11.5, has_image.then_some(Message::ZoomOut), false, look),
            zoom_label,
            pill_icon_btn(sym::PLUS, 11.5, has_image.then_some(Message::ZoomIn), false, look),
        ])
        .spacing(PILL_GAP)
        .align_y(Alignment::Center)
        .into(),
        look,
    );

    let mut end = Vec::with_capacity(4);
    if shows_zoom(app.window.width) {
        end.push(zoom_pill);
    }
    end.extend([
        circle_pill_btn(sym::INFO_CIRCLE, 13.0, app.props.open, Message::Props(props::Message::Toggle), look),
        circle_pill_btn(sym::ELLIPSIS, 13.0, app.menu_open, Message::MenuToggle, look),
        lume_ui::lights::window_menu_button(look.dark, Message::WindowMenu),
    ]);
    let end = widget::row::with_children(end).spacing(END_GAP).align_y(Alignment::Center);

    // The window's frame, drawn here as Files, Settings and Terminal draw
    // theirs (the compositor leaves `org.lumeos.*` windows to the app): the
    // traffic lights at the left end (`lume_ui::framed`), the window menu's
    // `⌄` at the right.
    let lights = widget::container(lume_ui::lights::view(app.lights, look.dark, Message::Lights))
        .width(LIGHTS_SLOT)
        .align_x(Alignment::Start)
        .align_y(Alignment::Center);

    let bar_row = widget::row::with_children(vec![lights.into(), nav, center.into(), end.into()])
        .spacing(ROW_GAP)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill);

    // The strip's empty parts (the title too) move the window past the drag
    // threshold, and a double-click zooms it, as Files' toolbar.
    let bar = lume_ui::unified::strip(
        widget::container(bar_row)
            .width(Length::Fill)
            .height(STRIP_H)
            .padding(Padding { top: 0.0, right: lume_ui::framed::END, bottom: 0.0, left: lume_ui::framed::LEFT })
            .class(fill_color(look.header_bg, look.fg)),
        Message::Drag,
        Message::ToggleMaximize,
    );

    widget::column::with_children(vec![bar, hairline(look.divider, Length::Fill, Length::Fixed(1.0))])
        .width(Length::Fill)
        .into()
}

/// The stage, or what stands in for it: the error, or a calm LumeOS empty state.
fn stage(app: &App, look: ViewerLook) -> Element<'_, Message> {
    let hint = if app.fullscreen && !look.dark {
        Color::from_rgb8(0x95, 0x9D, 0xAC)
    } else {
        look.fg_subtle
    };
    let empty_state = |title: String, sub: Option<String>| -> Element<'_, Message> {
        let badge_bg = if look.dark || app.fullscreen {
            Color::from_rgba(1.0, 1.0, 1.0, 0.06)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.05)
        };
        let mut col = widget::column::with_capacity(3)
            .push(
                widget::container(symbol(sym::PHOTO, 26.0, Weight::Normal).class(cosmic::style::Text::Color(hint)))
                    .width(56)
                    .height(56)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| {
                        cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(badge_bg)),
                            border: Border { radius: 16.0.into(), width: 1.0, color: look.divider },
                            ..Default::default()
                        }
                    }))),
            )
            .push(
                widget::text(title)
                    .size(lume_ui::text::px(14.5))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(if app.fullscreen { Color::WHITE } else { look.fg })),
            )
            .spacing(10)
            .align_x(Alignment::Center);
        if let Some(detail) = sub {
            col = col.push(
                widget::text(detail)
                    .size(lume_ui::text::px(12.5))
                    .class(cosmic::style::Text::Color(hint))
                    .align_x(Alignment::Center),
            );
        }
        widget::container(col).center(Length::Fill).padding(24).into()
    };

    // The canvas is always there (empty without an image), so its bounds
    // are known before the first image arrives; a message goes over it.
    let mut layers = vec![stage::view(&app.viewport, &app.canvas_cache).map(Message::Stage)];
    if let Some(err) = &app.error {
        let name = app.current().map(|p| crate::file_name(p)).unwrap_or_default();
        layers.push(empty_state(format!("Could not open {name}"), Some(err.clone())));
    } else if app.nav.current().is_none() {
        layers.push(empty_state("No image open".to_string(), Some("Open an image from Files to view it here".to_string())));
    }
    if let Some(toast) = actions::toast(&app.actions, look) {
        layers.push(
            widget::container(toast)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::End)
                .padding(18)
                .into(),
        );
    }
    widget::container(cosmic::iced::widget::Stack::with_children(layers).width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(fill_color(look.stage_bg, look.fg))
        .into()
}

fn lume_menu_row<'a>(
    ic: Symbol,
    label: &'static str,
    accel: &'static str,
    danger: bool,
    msg: Message,
    look: ViewerLook,
) -> Element<'a, Message> {
    let fg = if danger { look.danger } else { look.fg };
    let icon_fg = if danger { look.danger } else { look.fg_subtle };
    let mut r = widget::row::with_capacity(3)
        .push(
            widget::container(symbol(ic, 13.0, Weight::Medium).class(cosmic::style::Text::Color(icon_fg)))
                .width(18)
                .align_x(Alignment::Center),
        )
        .push(
            widget::text(label)
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::Font { weight: Weight::Medium, ..cosmic::font::default() })
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg))
                .width(Length::Fill),
        )
        .spacing(10)
        .align_y(Alignment::Center);
    if !accel.is_empty() {
        r = r.push(
            widget::text(accel)
                .size(lume_ui::text::px(11.5))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        );
    }
    let hover = if danger { Color { a: if look.dark { 0.16 } else { 0.10 }, ..look.danger } } else { look.hover_bg };
    let pressed = if danger { Color { a: if look.dark { 0.24 } else { 0.16 }, ..look.danger } } else { look.pressed_bg };
    widget::mouse_area(
        widget::button::custom(widget::container(r).width(Length::Fill).height(30).align_y(Alignment::Center).padding([0, 10]))
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(|_, _| widget::button::Style::new()),
                disabled: Box::new(|_| widget::button::Style::new()),
                hovered: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = Some(Background::Color(hover));
                    st.border_radius = 8.0.into();
                    st
                }),
                pressed: Box::new(move |_, _| {
                    let mut st = widget::button::Style::new();
                    st.background = Some(Background::Color(pressed));
                    st.border_radius = 8.0.into();
                    st
                }),
            })
            .on_press(msg),
    )
    .interaction(mouse::Interaction::Pointer)
    .into()
}

fn lume_menu_sep(look: ViewerLook) -> Element<'static, Message> {
    widget::container(hairline(look.divider, Length::Fill, Length::Fixed(1.0)))
        .padding([4, 8])
        .width(Length::Fill)
        .into()
}

/// The LumeOS `⋯` popover menu, anchored cleanly under its pill button.
fn menu(app: &App, look: ViewerLook) -> Element<'_, Message> {
    let has_image = app.viewport.image().is_some();
    let animated = app.viewport.image().is_some_and(|i| i.frames.len() > 1);
    let mut items: Vec<Element<'_, Message>> = Vec::new();
    if has_image && !animated {
        items.push(lume_menu_row(sym::ROTATE_LEFT, "Rotate Left", "Ctrl+Shift+R", false, Message::Rotate(false), look));
        items.push(lume_menu_row(sym::ROTATE_RIGHT, "Rotate Right", "Ctrl+R", false, Message::Rotate(true), look));
        items.push(lume_menu_sep(look));
    }
    if has_image {
        items.push(lume_menu_row(sym::DOC_ON_DOC, "Copy Image", "Ctrl+C", false, Message::Actions(actions::Message::Copy), look));
        items.push(lume_menu_row(
            sym::PHOTO_ON_RECTANGLE,
            "Set as Wallpaper",
            "",
            false,
            Message::Actions(actions::Message::SetWallpaper),
            look,
        ));
        items.push(lume_menu_row(
            sym::TRASH,
            "Move to Trash",
            "Delete",
            true,
            Message::Actions(actions::Message::Trash),
            look,
        ));
        items.push(lume_menu_sep(look));
    }
    items.push(lume_menu_row(
        if app.fullscreen { sym::ARROW_DOWN_RIGHT_AND_ARROW_UP_LEFT } else { sym::ARROW_UP_LEFT_AND_ARROW_DOWN_RIGHT },
        if app.fullscreen { "Exit Full Screen" } else { "Full Screen" },
        "F11",
        false,
        Message::Fullscreen,
        look,
    ));
    items.push(lume_menu_row(
        sym::INFO_CIRCLE,
        "Properties",
        "Alt+Enter",
        false,
        Message::Props(props::Message::Toggle),
        look,
    ));

    let card = widget::container(widget::column::with_children(items).spacing(2))
        .width(Length::Fixed(248.0))
        .padding(6)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(look.card_bg)),
            border: Border { radius: 14.0.into(), width: 1.0, color: look.pill_edge },
            shadow: Shadow { color: look.shadow, offset: Vector::new(0.0, 8.0), blur_radius: 24.0 },
            ..Default::default()
        })));

    // A press on the card stays there; anywhere else closes the menu.
    let card = widget::mouse_area(card).on_press(Message::Nop);
    widget::mouse_area(
        widget::container(card)
            .padding({
                let (top, right) = menu_anchor(app.fullscreen);
                Padding { top, right, bottom: 0.0, left: 0.0 }
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End),
    )
    .on_press(Message::MenuClose)
    .into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let look = ViewerLook::from_palette(&app.look, app.fullscreen);
    let mut body = widget::row::with_capacity(3).push(stage(app, look)).height(Length::Fill);
    let dims = app.viewport.image().map(|i| (i.width, i.height));
    let animated = app.viewport.image().is_some_and(|i| i.frames.len() > 1);
    if !app.fullscreen
        && let Some(pane) = props::view(&app.props, dims, animated, look)
    {
        body = body.push(hairline(look.divider, Length::Fixed(1.0), Length::Fill)).push(pane);
    }
    let mut column = widget::column::with_capacity(2);
    if !app.fullscreen {
        column = column.push(header(app, look));
    }
    let window: Element<'_, Message> = widget::container(column.push(body))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(fill_color(look.stage_bg, look.fg))
        .into();
    if app.menu_open {
        cosmic::iced::widget::Stack::with_children(vec![window, menu(app, look)]).into()
    } else {
        window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_fits_every_width_down_to_the_windows_least() {
        // From the narrowest window up: what the strip shows (the zoom capsule
        // or not) plus the title's least never passes the window's width.
        let mut w = MIN_WIDTH;
        while w <= 2400.0 {
            let fixed = fixed_w(shows_zoom(w));
            assert!(fixed + TITLE_MIN <= w, "at {w}: {fixed} of controls and {TITLE_MIN} of title");
            w += 1.0;
        }
        // At the least the zoom gives way; at the default size it shows.
        assert!(!shows_zoom(MIN_WIDTH));
        assert!(shows_zoom(1100.0));
    }

    #[test]
    fn the_menu_card_sits_under_the_dots_or_in_the_corner_in_full_screen() {
        let (top, right) = menu_anchor(false);
        assert_eq!(top, STRIP_H + MENU_GAP);
        // The ⋯ is the end's control before the `⌄`: its right edge is the
        // window menu's width and a gap in from the strip's end.
        assert_eq!(right, end_w(false) - (ROUND_W + END_GAP + ROUND_W) + lume_ui::framed::END);
        // Full screen: no strip and no `⌄` to clear.
        assert_eq!(menu_anchor(true), (MENU_INSET, MENU_INSET));
    }
}
