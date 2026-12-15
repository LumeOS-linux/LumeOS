// SPDX-License-Identifier: GPL-3.0-or-later
//! Crisp inline SVG icon handles (straight-alpha `currentColor`) matching LumeOS conventions.

use std::rc::Rc;
use std::sync::LazyLock;

use cosmic::Element;
use cosmic::iced::Color;
use cosmic::widget::svg;

fn stroke_svg(vb: u32, stroke: &str, body: &str) -> svg::Handle {
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{vb}" height="{vb}" viewBox="0 0 {vb} {vb}" fill="none" stroke="currentColor" stroke-width="{stroke}" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"#
    );
    svg::Handle::from_memory(doc.into_bytes())
}

fn fill_svg(vb: u32, body: &str) -> svg::Handle {
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{vb}" height="{vb}" viewBox="0 0 {vb} {vb}" fill="currentColor">{body}</svg>"#
    );
    svg::Handle::from_memory(doc.into_bytes())
}

/// Render an inline SVG icon tinted with `color` at `size` logical px.
pub fn glyph<'a, M: 'a>(handle: &svg::Handle, size: f32, color: Color) -> Element<'a, M> {
    svg(handle.clone())
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style {
            color: Some(color),
        })))
        .into()
}

/// Plume feather + subtle sparkle mark.
pub static PLUME: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        20,
        "1.65",
        r#"<path d="M16.8 3.2C12.2 3.4 8.0 6.1 5.6 10.6L3.4 16.6L9.4 14.4C13.9 12.0 16.6 7.8 16.8 3.2Z"/><path d="M3.4 16.6L11.8 8.2"/><path d="M7.8 12.2H11.5"/>"#,
    )
});

/// Sparkle icon for quick AI actions.
pub static SPARKLE: LazyLock<svg::Handle> = LazyLock::new(|| {
    fill_svg(
        16,
        r#"<path d="M7.4 1.3L8.8 5.8L13.3 7.2L8.8 8.6L7.4 13.1L6.0 8.6L1.5 7.2L6.0 5.8Z M12.4 10.2L13.0 12.1L14.9 12.7L13.0 13.3L12.4 15.2L11.8 13.3L9.9 12.7L11.8 12.1Z"/>"#,
    )
});

/// Microphone active.
pub static MIC: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.6",
        r#"<rect x="6.5" y="2.2" width="5" height="8.6" rx="2.5"/><path d="M4.2 8.8A4.8 4.8 0 0 0 13.8 8.8"/><line x1="9" y1="13.6" x2="9" y2="16.0"/><line x1="6.6" y1="16.0" x2="11.4" y2="16.0"/>"#,
    )
});

/// Microphone muted / off.
pub static MIC_OFF: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.6",
        r#"<path d="M6.5 5.4V4.7A2.5 2.5 0 0 1 11.5 4.7V8.3"/><path d="M6.5 8.5V8.8A2.5 2.5 0 0 0 10.6 10.7"/><path d="M4.2 8.8A4.8 4.8 0 0 0 12.3 12.2"/><line x1="9" y1="13.6" x2="9" y2="16.0"/><line x1="6.6" y1="16.0" x2="11.4" y2="16.0"/><line x1="2.8" y1="2.8" x2="15.2" y2="15.2"/>"#,
    )
});

/// Screen / active window vision.
pub static SCREEN: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.6",
        r#"<rect x="2.4" y="3.2" width="13.2" height="9.2" rx="1.8"/><line x1="6.2" y1="15.0" x2="11.8" y2="15.0"/><line x1="9.0" y1="12.4" x2="9.0" y2="15.0"/>"#,
    )
});

/// Ghost / click-through stealth mode (eye-off).
pub static GHOST: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.6",
        r#"<path d="M2.5 9.0C4.2 5.9 6.5 4.6 9.0 4.6C11.5 4.6 13.8 5.9 15.5 9.0C13.8 12.1 11.5 13.4 9.0 13.4C6.5 13.4 4.2 12.1 2.5 9.0Z"/><circle cx="9" cy="9" r="2.1"/><line x1="3.0" y1="3.0" x2="15.0" y2="15.0"/>"#,
    )
});

/// Open eye: visible to screenshots and screen capture (dev mode).
pub static EYE: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.6",
        r#"<path d="M2.5 9.0C4.2 5.9 6.5 4.6 9.0 4.6C11.5 4.6 13.8 5.9 15.5 9.0C13.8 12.1 11.5 13.4 9.0 13.4C6.5 13.4 4.2 12.1 2.5 9.0Z"/><circle cx="9" cy="9" r="2.2"/>"#,
    )
});

/// Shield: hidden from screen sharing and screenshots (stealth on).
pub static SHIELD: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.6",
        r#"<path d="M9.0 2.4L14.6 4.7V8.8C14.6 12.2 12.2 14.8 9.0 15.8C5.8 14.8 3.4 12.2 3.4 8.8V4.7L9.0 2.4Z"/><polyline points="6.6 9.1 8.3 10.8 11.7 7.4"/>"#,
    )
});

/// Send arrow-up.
pub static SEND: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        18,
        "1.9",
        r#"<line x1="9" y1="14.2" x2="9" y2="4.0"/><polyline points="4.6 8.2 9 3.8 13.4 8.2"/>"#,
    )
});

/// Stop square.
pub static STOP: LazyLock<svg::Handle> = LazyLock::new(|| {
    fill_svg(16, r#"<rect x="3.5" y="3.5" width="9" height="9" rx="2.0"/>"#)
});

/// Copy clipboard.
pub static COPY: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        16,
        "1.45",
        r#"<rect x="5.4" y="5.4" width="8.0" height="8.4" rx="1.6"/><path d="M10.6 5.4V3.8A1.4 1.4 0 0 0 9.2 2.4H3.8A1.4 1.4 0 0 0 2.4 3.8V9.2A1.4 1.4 0 0 0 3.8 10.6H5.4"/>"#,
    )
});

/// Checkmark (copied / active).
pub static CHECK: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(16, "1.8", r#"<polyline points="3.2 8.4 6.6 11.8 13.0 4.6"/>"#)
});

/// Collapse panel to pill.
pub static COLLAPSE: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        16,
        "1.6",
        r#"<polyline points="4.2 10.0 8.0 6.2 11.8 10.0"/>"#,
    )
});

/// Chevron down.
pub static CHEVRON_DOWN: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(14, "1.65", r#"<polyline points="3.5 5.2 7.0 8.8 10.5 5.2"/>"#)
});

/// Export / download session Markdown.
pub static EXPORT: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        16,
        "1.5",
        r#"<path d="M8.0 2.6V10.2"/><polyline points="4.8 7.2 8.0 10.4 11.2 7.2"/><path d="M3.0 11.4V12.4A1.2 1.2 0 0 0 4.2 13.6H11.8A1.2 1.2 0 0 0 13.0 12.4V11.4"/>"#,
    )
});

/// Sliders / settings / mode.
pub static SLIDERS: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        16,
        "1.45",
        r#"<line x1="2.6" y1="4.6" x2="13.4" y2="4.6"/><circle cx="5.8" cy="4.6" r="1.4"/><line x1="2.6" y1="8.0" x2="13.4" y2="8.0"/><circle cx="10.4" cy="8.0" r="1.4"/><line x1="2.6" y1="11.4" x2="13.4" y2="11.4"/><circle cx="6.8" cy="11.4" r="1.4"/>"#,
    )
});

/// Lightning bolt ("Send now" steer).
pub static BOLT: LazyLock<svg::Handle> = LazyLock::new(|| {
    fill_svg(
        16,
        r#"<path d="M9.3 1.5L3.4 9.0H7.8L6.7 14.5L12.6 7.0H8.2L9.3 1.5Z"/>"#,
    )
});

/// Close X.
pub static CLOSE: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        14,
        "1.75",
        r#"<line x1="3.4" y1="3.4" x2="10.6" y2="10.6"/><line x1="10.6" y1="3.4" x2="3.4" y2="10.6"/>"#,
    )
});

/// 6-dot subtle drag/anchor grip for the floating command pill.
pub static GRIP: LazyLock<svg::Handle> = LazyLock::new(|| {
    fill_svg(
        12,
        r#"<circle cx="4.0" cy="2.6" r="1.15"/><circle cx="8.0" cy="2.6" r="1.15"/><circle cx="4.0" cy="6.0" r="1.15"/><circle cx="8.0" cy="6.0" r="1.15"/><circle cx="4.0" cy="9.4" r="1.15"/><circle cx="8.0" cy="9.4" r="1.15"/>"#,
    )
});

/// Plus icon (+ Attach .md playbook).
pub static PLUS: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        14,
        "1.7",
        r#"<line x1="7.0" y1="2.8" x2="7.0" y2="11.2"/><line x1="2.8" y1="7.0" x2="11.2" y2="7.0"/>"#,
    )
});

/// Refresh arrows (Refresh Summary).
pub static REFRESH: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        16,
        "1.55",
        r#"<path d="M13.2 8.0A5.2 5.2 0 1 1 11.7 4.3"/><polyline points="12.4 2.2 12.2 5.0 9.4 4.8"/>"#,
    )
});

/// Arrow up-right (Follow-up quick action).
pub static ARROW_UP_RIGHT: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        14,
        "1.6",
        r#"<line x1="3.8" y1="10.2" x2="10.2" y2="3.8"/><polyline points="5.2 3.8 10.2 3.8 10.2 8.8"/>"#,
    )
});

/// Three horizontal lines (Recap quick action).
pub static RECAP: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        14,
        "1.55",
        r#"<line x1="2.6" y1="4.0" x2="11.4" y2="4.0"/><line x1="2.6" y1="7.0" x2="11.4" y2="7.0"/><line x1="2.6" y1="10.0" x2="8.4" y2="10.0"/>"#,
    )
});

/// Electric plug / MCP tools icon.
pub static PLUG: LazyLock<svg::Handle> = LazyLock::new(|| {
    stroke_svg(
        16,
        "1.5",
        r#"<path d="M6.0 2.5V5.8"/><path d="M10.0 2.5V5.8"/><path d="M4.2 5.8H11.8V7.8A3.8 3.8 0 0 1 8.0 11.6A3.8 3.8 0 0 1 4.2 7.8Z"/><path d="M8.0 11.6V13.8"/>"#,
    )
});
