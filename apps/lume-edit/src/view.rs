// SPDX-License-Identifier: GPL-3.0-only
//! Opaque fills. libcosmic's window is transparent; with
//! `content_container = false` nothing paints under the content, so the root
//! and the text pane paint their own (transparency only comes from
//! Hyprland's window opacity, never from the app).

use cosmic::iced::{Background, Color};

/// The text pane: Theme.settingsContentBg (white in light, near black in dark).
pub fn content_bg(theme: &cosmic::Theme) -> Color {
    if theme.cosmic().is_dark { Color::from_rgb(0.067, 0.067, 0.075) } else { Color::WHITE }
}

/// The window's fill under everything: the theme's background, opaque.
pub fn window_bg(theme: &cosmic::Theme) -> Color {
    Color { a: 1.0, ..theme.cosmic().bg_color().into() }
}

/// An opaque container class.
pub fn fill(color: fn(&cosmic::Theme) -> Color) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |theme: &cosmic::Theme| {
        let on: Color = theme.cosmic().on_bg_color().into();
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(color(theme))),
            text_color: Some(on),
            icon_color: Some(on),
            ..Default::default()
        }
    }))
}
