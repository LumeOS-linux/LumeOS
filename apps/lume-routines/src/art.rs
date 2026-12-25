// SPDX-License-Identifier: GPL-3.0-only
//! The drawings of the catalogue's icons and of the window's own: lines of one
//! weight on a square of 24, with round ends. The colour is given where one is
//! drawn. An icon this version has no drawing of is the routine's own.

use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::Color;
use cosmic::widget::{icon, svg};

macro_rules! drawn {
    ($inside:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">"#,
            $inside,
            "</svg>"
        )
        .as_bytes()
    };
}

fn drawing(name: &str) -> &'static [u8] {
    match name {
        // The catalogue's.
        "app-window" => drawn!(r#"<rect x="3" y="4.5" width="18" height="15" rx="3"/><path d="M3 9h18M6 6.8h.01M8.6 6.8h.01"/>"#),
        "question" => drawn!(r#"<circle cx="12" cy="12" r="9"/><path d="M9.4 9.4a2.7 2.7 0 1 1 3.9 2.4c-.9.5-1.3 1-1.3 1.9M12 16.8h.01"/>"#),
        "contrast" => drawn!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 3v18"/><path d="M12 3a9 9 0 0 1 0 18z" fill="black"/>"#),
        "brightness" => drawn!(r#"<circle cx="12" cy="12" r="4"/><path d="M12 2.8v2M12 19.2v2M2.8 12h2M19.2 12h2M5.5 5.5l1.4 1.4M17.1 17.1l1.4 1.4M18.5 5.5l-1.4 1.4M6.9 17.1l-1.4 1.4"/>"#),
        "speaker" => drawn!(r#"<path d="M4 9.8v4.4h3.2l4.6 3.8V6L7.2 9.8z"/><path d="M15.3 9.2a4 4 0 0 1 0 5.6M18 6.6a7.6 7.6 0 0 1 0 10.8"/>"#),
        "leave" => drawn!(r#"<path d="M10.5 4H7a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h3.5M15.5 8l4 4-4 4M19.5 12H10"/>"#),
        "clock" => drawn!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.2 2"/>"#),
        // The phone's own.
        "airplane" => drawn!(r#"<path d="M12 3c.9 0 1.5 1 1.5 2.4v3.9L21 13.8v1.9l-7.5-2.2v4.2l2 1.6V21L12 20l-3.5 1v-1.700l2-1.600v-4.200L3 15.700v-1.900l7.5-4.500V5.400C10.5 4 11.1 3 12 3z"/>"#),
        "battery" => drawn!(r#"<rect x="2.5" y="7.5" width="17" height="9" rx="2.5"/><path d="M22 11v2M6 10.800v2.4"/>"#),
        "gauge" => drawn!(r#"<path d="M5.6 18.400a9 9 0 1 1 12.8 0M12 13.500l4-4.5"/>"#),
        "picture" => drawn!(r#"<rect x="3.5" y="4.5" width="17" height="15" rx="3"/><path d="M4 16l4.5-4.5 4 4 2.5-2.5 5 4.500M15.5 8.800h.01"/>"#),
        // The window's.
        "list" => drawn!(r#"<path d="M4 7h16M4 12h16M4 17h16"/>"#),
        "stop" => drawn!(r#"<rect x="6.5" y="6.5" width="11" height="11" rx="1.5"/>"#),
        "play" => drawn!(r#"<path d="M8 5.500v13l10.5-6.500z" fill="black"/>"#),
        "plus" => drawn!(r#"<path d="M12 5v14M5 12h14"/>"#),
        "minus" => drawn!(r#"<path d="M5 12h14"/>"#),
        "check" => drawn!(r#"<path d="M5 12.500l4.6 4.500L19 7.5"/>"#),
        "back" => drawn!(r#"<path d="M14.5 5.500L8 12l6.5 6.5"/>"#),
        "undo" => drawn!(r#"<path d="M8.5 5L4.5 9l4 4M4.5 9h9.500a5 5 0 0 1 0 10h-3.5"/>"#),
        "search" => drawn!(r#"<circle cx="10.8" cy="10.8" r="6.3"/><path d="M15.5 15.500L20 20"/>"#),
        "pc" => drawn!(r#"<rect x="3" y="4.5" width="18" height="12" rx="2.5"/><path d="M12 16.500V20M8.5 20h7"/>"#),
        "phone" => drawn!(r#"<rect x="7" y="2.5" width="10" height="19" rx="2.8"/><path d="M11 18.500h2"/>"#),
        "trash" => drawn!(r#"<path d="M4.5 7h15M9.5 7V4.500h5V7M6.5 7l.8 12.500h9.400L17.5 7"/>"#),
        "away" => drawn!(r#"<path d="M12 4L3 19.500h18zM12 10v4.200M12 17h.01"/>"#),
        _ => drawn!(r#"<path d="M4 9a8 8 0 0 1 14.5-2.500M20 15a8 8 0 0 1-14.5 2.500M18.8 2.800v4h-4M5.2 21.200v-4h4"/>"#),
    }
}

/// `name`, `size` across, in `color`.
pub fn art<'a, M: 'a>(name: &str, size: f32, color: Color) -> Element<'a, M> {
    svg(svg::Handle::from_memory(drawing(name)))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// The same for a button, which gives it its colour.
pub fn handle(name: &str) -> icon::Handle {
    icon::from_svg_bytes(drawing(name)).symbolic(true)
}

#[cfg(test)]
mod tests {
    use lume_routines::catalog::Catalog;

    use super::*;

    /// Each icon the catalogue asks for has a drawing of its own.
    #[test]
    fn the_catalogue_is_drawn() {
        let catalog = Catalog::get();
        let none = drawing("");
        for entry in catalog.triggers.iter().chain(&catalog.actions) {
            assert_ne!(drawing(&entry.icon), none, "{}", entry.icon);
        }
    }
}
