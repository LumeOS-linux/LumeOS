// SPDX-License-Identifier: GPL-3.0-only
//! The lock screen's look, carried over from `lume-greeter`'s lock mode.
//!
//! The surface is opaque: wallpaper (or the aurora gradient) drawn by this
//! client. The pills are tints over that wallpaper, nothing pretends to blur
//! what is behind it (no cached blurred copy, no fixed window alpha).

use std::sync::LazyLock;

use cosmic::iced::core::font::{Font, Weight};
use cosmic::iced::{Background, Border, Color, Length, Radians, Shadow, Vector, gradient};
use cosmic::widget::{self, button, container, svg};
use cosmic::Element;
use lume_ui::text::Style as TextStyle;

fn icon(bytes: &'static [u8]) -> svg::Handle {
    svg::Handle::from_memory(bytes.to_vec())
}

pub static ARROW_RIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M13 6l6 6-6 6"/></svg>"#;

pub static ICON_ARROW_RIGHT: LazyLock<svg::Handle> = LazyLock::new(|| icon(ARROW_RIGHT));

pub static ICON_LOCK: LazyLock<svg::Handle> = LazyLock::new(|| {
    icon(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2.5"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>"#)
});

/// ⇪: an up arrow over a bar, the Caps Lock key's legend.
pub static ICON_CAPS: LazyLock<svg::Handle> = LazyLock::new(|| {
    icon(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.5l7.5 8H15.5v4h-7v-4H4.5z"/><path d="M8.5 20h7"/></svg>"#)
});

pub static ICON_WIFI: LazyLock<svg::Handle> = LazyLock::new(|| {
    icon(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.55a11 11 0 0 1 14.08 0"/><path d="M8.53 16.11a6 6 0 0 1 6.95 0"/><circle cx="12" cy="19.5" r="1" fill="currentColor"/></svg>"#)
});

pub static ICON_ETHERNET: LazyLock<svg::Handle> = LazyLock::new(|| {
    icon(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8"/><path d="M12 16v4"/></svg>"#)
});

pub static ICON_BATTERY: LazyLock<svg::Handle> = LazyLock::new(|| {
    icon(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="7" width="17" height="10" rx="2.5"/><path d="M21.5 10v4"/></svg>"#)
});

// ---- type: lume-ui's faces (SF Pro Text / Display) at the greeter's sizes ----

pub fn medium_font() -> Font {
    Font { weight: Weight::Medium, ..TextStyle::Body.font() }
}

pub fn semibold_font() -> Font {
    Font { weight: Weight::Semibold, ..TextStyle::Body.font() }
}

pub fn display_font_medium() -> Font {
    Font { weight: Weight::Medium, ..TextStyle::LargeTitle.font() }
}

pub fn display_font_semibold() -> Font {
    Font { weight: Weight::Semibold, ..TextStyle::LargeTitle.font() }
}

pub fn white_text(alpha: f32) -> cosmic::theme::Text {
    cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, alpha))
}

pub fn error_text() -> cosmic::theme::Text {
    cosmic::theme::Text::Color(Color::from_rgb8(0xFC, 0xA5, 0xA5))
}

pub fn caps_text() -> cosmic::theme::Text {
    cosmic::theme::Text::Color(Color::from_rgb8(0xFD, 0xE6, 0x8A))
}

pub fn svg_white(alpha: f32) -> cosmic::theme::Svg {
    cosmic::theme::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(Color::from_rgba(1.0, 1.0, 1.0, alpha)) }))
}

// ---- backdrop ----

/// No wallpaper (or not decoded yet): the greeter's night aurora gradient.
pub fn aurora_backdrop<'a, M: 'a>() -> Element<'a, M> {
    let grad = gradient::Linear::new(Radians(2.42))
        .add_stop(0.0, Color::from_rgb8(0x09, 0x10, 0x22))
        .add_stop(0.32, Color::from_rgb8(0x11, 0x22, 0x46))
        .add_stop(0.65, Color::from_rgb8(0x19, 0x3D, 0x68))
        .add_stop(0.86, Color::from_rgb8(0x1E, 0x31, 0x5C))
        .add_stop(1.0, Color::from_rgb8(0x10, 0x17, 0x2D));
    fill_with(Background::Gradient(grad.into()))
}

/// The vertical scrim that keeps the clock and the pill readable.
pub fn vignette<'a, M: 'a>(is_active: bool) -> Element<'a, M> {
    let (top_a, mid_a, bot_a) = if is_active { (0.24, 0.05, 0.34) } else { (0.14, 0.08, 0.18) };
    let grad = gradient::Linear::new(Radians(std::f32::consts::PI))
        .add_stop(0.0, Color::from_rgba(0.03, 0.05, 0.10, top_a))
        .add_stop(0.45, Color::from_rgba(0.03, 0.05, 0.10, mid_a))
        .add_stop(1.0, Color::from_rgba(0.02, 0.04, 0.09, bot_a));
    fill_with(Background::Gradient(grad.into()))
}

fn fill_with<'a, M: 'a>(bg: Background) -> Element<'a, M> {
    container(widget::Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg),
            ..Default::default()
        })))
        .into()
}

pub fn status_dot<'a, M: 'a>() -> Element<'a, M> {
    container(widget::Space::new())
        .width(3)
        .height(3)
        .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.36))),
            border: Border { radius: 2.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

// ---- containers ----

pub fn status_pill_class() -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(|_| container::Style {
        background: Some(Background::Color(Color::from_rgba(0.06, 0.09, 0.16, 0.34))),
        border: Border { color: Color::from_rgba(1.0, 1.0, 1.0, 0.16), width: 1.0, radius: 999.0.into() },
        shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.20), offset: Vector::new(0.0, 4.0), blur_radius: 14.0 },
        ..Default::default()
    }))
}

fn avatar_border(bg: Background) -> container::Style {
    container::Style {
        background: Some(bg),
        border: Border { color: Color::from_rgba(1.0, 1.0, 1.0, 0.34), width: 2.0, radius: 42.0.into() },
        shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.36), offset: Vector::new(0.0, 8.0), blur_radius: 22.0 },
        ..Default::default()
    }
}

pub fn avatar_frame_class() -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(|_| avatar_border(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)))))
}

pub fn initials_avatar_class() -> cosmic::style::Container<'static> {
    let grad = gradient::Linear::new(Radians(2.35))
        .add_stop(0.0, Color::from_rgb8(0x38, 0xBD, 0xF8))
        .add_stop(0.55, Color::from_rgb8(0x4F, 0x46, 0xE5))
        .add_stop(1.0, Color::from_rgb8(0x31, 0x2E, 0x81));
    cosmic::style::Container::Custom(Box::new(move |_| avatar_border(Background::Gradient(grad.into()))))
}

pub fn password_pill_class(has_error: bool) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.16))),
        border: Border {
            color: if has_error { Color::from_rgba(0.98, 0.50, 0.50, 0.78) } else { Color::from_rgba(1.0, 1.0, 1.0, 0.30) },
            width: 1.0,
            radius: 20.0.into(),
        },
        shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.28), offset: Vector::new(0.0, 6.0), blur_radius: 18.0 },
        ..Default::default()
    }))
}

// ---- controls ----

pub fn circular_submit_button_class(ready: bool) -> cosmic::theme::Button {
    let look = |bg: f32, line: f32| button::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, bg))),
        border_radius: 14.0.into(),
        border_width: 1.0,
        border_color: Color::from_rgba(1.0, 1.0, 1.0, line),
        ..Default::default()
    };
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| if ready { look(0.24, 0.36) } else { look(0.12, 0.16) }),
        disabled: Box::new(|_| button::Style::default()),
        hovered: Box::new(move |_, _| look(0.34, 0.50)),
        pressed: Box::new(move |_, _| look(0.42, 0.55)),
    }
}

pub fn frosted_input_style() -> cosmic::theme::TextInput {
    let base = || cosmic::widget::text_input::Appearance {
        background: Background::Color(Color::TRANSPARENT),
        border_radius: 16.0.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: Color::from_rgba(1.0, 1.0, 1.0, 0.70),
        placeholder_color: Color::from_rgba(1.0, 1.0, 1.0, 0.56),
        selected_text_color: Color::WHITE,
        icon_color: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.80)),
        text_color: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.98)),
        selected_fill: Color::from_rgba(0.23, 0.51, 0.96, 0.55),
    };
    cosmic::theme::TextInput::Custom {
        active: Box::new(move |_| base()),
        error: Box::new(move |_| base()),
        hovered: Box::new(move |_| base()),
        focused: Box::new(move |_| base()),
        disabled: Box::new(move |_| {
            let mut app = base();
            app.text_color = Some(Color::from_rgba(1.0, 1.0, 1.0, 0.50));
            app
        }),
    }
}
