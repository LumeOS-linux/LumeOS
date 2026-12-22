//! The bar's drawn glyphs (the QML components SpeakerIcon, BatteryGlyph and
//! ControlCenterGlyph), as SVG built for the state and the ink color, so
//! they stay crisp at any scale.

use cosmic::iced::Color;
use cosmic::widget::svg;

fn hex(c: Color) -> String {
    let [r, g, b, _] = c.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn handle(body: String, w: f32, h: f32) -> svg::Handle {
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{body}</svg>"#
    );
    svg::Handle::from_memory(doc.into_bytes())
}

/// LumeOS speaker: geometric outline cone with vertical acoustic bars
/// (or a crisp cross when muted), 16 px square.
pub fn speaker(level: f32, ink: Color) -> svg::Handle {
    let c = hex(ink);
    let a = ink.a;
    let mut body = format!(
        r#"<g fill="none" stroke="{c}" stroke-linecap="round" stroke-linejoin="round">"#
    );
    // Geometric outline speaker cone.
    body += &format!(
        r#"<path d="M2.2 6.0 H4.7 L8.2 3.1 V12.9 L4.7 10.0 H2.2 A0.9 0.9 0 0 1 1.3 9.1 V6.9 A0.9 0.9 0 0 1 2.2 6.0 Z" stroke-width="1.35" stroke-opacity="{a}"/>"#
    );
    if level <= 0.0 {
        body += &format!(
            r#"<path d="M10.7 6.1 L14.1 9.5 M14.1 6.1 L10.7 9.5" stroke-width="1.35" stroke-opacity="{a}"/>"#
        );
    } else {
        let bar1 = ((level * 3.0) + 0.35).clamp(0.25, 1.0);
        let bar2 = (((level - 0.35) * 2.4)).clamp(0.0, 1.0);
        body += &format!(
            r#"<line x1="11.1" y1="6.0" x2="11.1" y2="10.0" stroke-width="1.4" stroke-opacity="{:.3}"/>"#,
            a * bar1
        );
        if bar2 > 0.05 {
            body += &format!(
                r#"<line x1="13.8" y1="4.4" x2="13.8" y2="11.6" stroke-width="1.4" stroke-opacity="{:.3}"/>"#,
                a * bar2
            );
        }
    }
    body += "</g>";
    handle(body, 16.0, 16.0)
}

/// The macOS Tahoe battery: rounded outline, level fill bar, right terminal
/// nub, and a charging bolt or AC plug cut out of the middle with a true SVG
/// mask so transparent / adaptive-ink topbars show through cleanly (25x12).
pub fn battery(level: f64, charging: bool, plugged: bool, ink: Color, _knockout: Color) -> svg::Handle {
    let level = level.clamp(0.0, 1.0) as f32;
    let (w, h, r, t, inset) = (22.0f32, 12.0f32, 3.8f32, 1.1f32, 2.2f32);
    let c = hex(ink);
    let fill_w = (1.5f32).max((w - inset * 2.0) * level);
    let ir = (r - inset).max(0.5);
    let shell = format!(
        r#"<path fill-rule="evenodd" fill="{c}" fill-opacity="{o:.3}" d="{outer} {inner}"/>"#,
        o = ink.a * 0.48,
        outer = rrect(0.0, 0.0, w, h, r),
        inner = rrect(t, t, w - 2.0 * t, h - 2.0 * t, r - t),
    );
    let bar_hex = if !charging && !plugged && level <= 0.20 {
        "#ff3b30".to_string()
    } else {
        c.clone()
    };
    let bar_alpha = if !charging && !plugged && level <= 0.20 { 0.96 } else { ink.a * 0.92 };
    let bar = format!(
        r#"<path fill="{bar_hex}" fill-opacity="{bar_alpha:.3}" d="{}"/>"#,
        rrect(inset, inset, fill_w, h - inset * 2.0, ir)
    );
    // Right terminal nub, rounded on the right.
    let (nx, ny, nw, nh) = (w + 1.0, (h - 4.2) / 2.0, 1.6f32, 4.2f32);
    let nub = format!(
        r#"<path fill="{c}" fill-opacity="{:.3}" d="M{nx} {ny} H{} A{nw} {nw} 0 0 1 {} {} V{} A{nw} {nw} 0 0 1 {} {} H{nx} Z"/>"#,
        ink.a * 0.48,
        nx,
        nx + nw,
        ny + nw,
        ny + nh - nw,
        nx,
        ny + nh,
    );
    // On AC: charging bolt while charging, plug when full/plugged.
    let state = if charging { Some(true) } else if plugged { Some(false) } else { None };
    let body = if let Some(bolt) = state {
        let (k, d, sw) = if bolt {
            let k = 13.0 / 24.0;
            (k, "M13.6 1.2 L4.2 13.4 L11.1 13.4 L9.9 22.8 L19.8 10.2 L12.8 10.2 Z", 2.1 / k)
        } else {
            let k = 10.6 / 24.0;
            (
                k,
                "M8.0 1.4 L10.5 1.4 L10.5 7.2 L8.0 7.2 Z M13.5 1.4 L16.0 1.4 L16.0 7.2 L13.5 7.2 Z M5.4 6.8 L18.6 6.8 L18.6 10.8 C18.6 14.2 16.3 16.7 13.3 17.2 L13.3 22.6 L10.7 22.6 L10.7 17.2 C7.7 16.7 5.4 14.2 5.4 10.8 Z",
                2.0 / k,
            )
        };
        let (gx, gy) = ((w - 24.0 * k) / 2.0, (h - 24.0 * k) / 2.0);
        format!(
            r#"<defs><mask id="cut"><rect x="0" y="0" width="25" height="12" fill="white"/><g transform="translate({gx:.3} {gy:.3}) scale({k:.4})"><path d="{d}" fill="black" stroke="black" stroke-width="{sw:.3}" stroke-linejoin="round"/></g></mask></defs><g mask="url(#cut)">{shell}{bar}</g>{nub}<g transform="translate({gx:.3} {gy:.3}) scale({k:.4})"><path d="{d}" fill="{c}" fill-opacity="{:.3}"/></g>"#,
            ink.a
        )
    } else {
        format!("{shell}{bar}{nub}")
    };
    handle(body, 25.0, 12.0)
}

/// Rounded rectangle SVG path.
fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> String {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    format!(
        "M{} {y} H{} A{r} {r} 0 0 1 {} {} V{} A{r} {r} 0 0 1 {} {} H{} A{r} {r} 0 0 1 {x} {} V{} A{r} {r} 0 0 1 {} {y} Z",
        x + r,
        x + w - r,
        x + w,
        y + r,
        y + h - r,
        x + w - r,
        y + h,
        x + r,
        y + h - r,
        y + r,
        x + r,
    )
}

/// LumeOS Control Center glyph: 2x2 soft squircle grid, two diagonally
/// tinted tiles and clean outlines.
pub fn control_center(height: f32, ink: Color) -> (svg::Handle, f32) {
    let c = hex(ink);
    let a = ink.a;
    let tint = a * 0.28;
    let body = format!(
        r#"<g stroke="{c}" stroke-opacity="{a:.3}" stroke-width="1.25">
<rect x="1.5" y="1.5" width="5.4" height="5.4" rx="2.0" fill="none"/>
<rect x="9.1" y="1.5" width="5.4" height="5.4" rx="2.0" fill="{c}" fill-opacity="{tint:.3}"/>
<rect x="1.5" y="9.1" width="5.4" height="5.4" rx="2.0" fill="{c}" fill-opacity="{tint:.3}"/>
<rect x="9.1" y="9.1" width="5.4" height="5.4" rx="2.0" fill="none"/>
</g>"#
    );
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{height}" height="{height}" viewBox="0 0 16 16">{body}</svg>"#
    );
    (svg::Handle::from_memory(doc.into_bytes()), height)
}

/// LumeOS Dynamic Island 4-bar audio equalizer (14x12).
#[allow(dead_code)]
pub fn equalizer(phase: f32, playing: bool, color: Color) -> svg::Handle {
    let c = hex(color);
    let a = if playing { color.a } else { color.a * 0.48 };
    let heights = if playing {
        [
            4.0 + 6.5 * ((phase * 1.15).sin() * 0.5 + 0.5),
            4.5 + 6.5 * ((phase * 1.45 + 1.4).sin() * 0.5 + 0.5),
            4.0 + 6.5 * ((phase * 1.30 + 2.8).sin() * 0.5 + 0.5),
            3.5 + 5.5 * ((phase * 1.60 + 4.1).sin() * 0.5 + 0.5),
        ]
    } else {
        [3.4, 5.2, 4.0, 3.0]
    };
    let mut body = String::new();
    for (i, h) in heights.into_iter().enumerate() {
        let x = 1.0 + i as f32 * 3.3;
        let y = (12.0 - h) / 2.0;
        body += &format!(
            r#"<rect x="{x:.1}" y="{y:.1}" width="2.0" height="{h:.1}" rx="1.0" fill="{c}" fill-opacity="{a:.3}"/>"#
        );
    }
    handle(body, 14.0, 12.0)
}

/// LumeOS search / Spotlight magnifying glass (15x15).
pub fn search(ink: Color) -> svg::Handle {
    let c = hex(ink);
    let a = ink.a;
    let body = format!(
        r#"<g fill="none" stroke="{c}" stroke-opacity="{a:.3}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="6.8" cy="6.8" r="4.6"/><line x1="10.2" y1="10.2" x2="13.8" y2="13.8"/></g>"#
    );
    handle(body, 15.0, 15.0)
}

/// LumeOS minimalist monochrome system emblem for the top-left bar slot
/// (Lume Spark optical 4-point star, 15x15).
pub fn lume_logo(ink: Color) -> svg::Handle {
    let c = hex(ink);
    let a = ink.a;
    let body = format!(
        r#"<path d="M12 1.8 C13.1 7.6 16.4 10.9 22.2 12 C16.4 13.1 13.1 16.4 12 22.2 C10.9 16.4 7.6 13.1 1.8 12 C7.6 10.9 10.9 7.6 12 1.8 Z" fill="{c}" fill-opacity="{a:.3}"/>"#
    );
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="15" height="15" viewBox="0 0 24 24">{body}</svg>"#
    );
    svg::Handle::from_memory(doc.into_bytes())
}

/// Lume's mark as a glyph, for the bar's system chip (15x15): the L of two
/// capsules and the spark, solid. Its edges fall on whole pixels at scale 1.6.
pub fn lume_mark(ink: Color) -> svg::Handle {
    let c = hex(ink);
    let a = ink.a;
    let body = format!(
        r#"<path d="M3.4375 1.25 A1.5625 1.5625 0 0 1 5 2.8125 V10.625 H10.9375 A1.5625 1.5625 0 0 1 10.9375 13.75 H3.4375 A1.5625 1.5625 0 0 1 1.875 12.1875 V2.8125 A1.5625 1.5625 0 0 1 3.4375 1.25 Z M10.3125 0.8125 C10.725 3.04 11.96 4.275 14.1875 4.6875 C11.96 5.1 10.725 6.335 10.3125 8.5625 C9.9 6.335 8.665 5.1 6.4375 4.6875 C8.665 4.275 9.9 3.04 10.3125 0.8125 Z" fill="{c}" fill-opacity="{a:.3}"/>"#
    );
    handle(body, 15.0, 15.0)
}

/// LumeOS sparkles glyph for the calm Dynamic Island idle state (12x12).
#[allow(dead_code)]
pub fn sparkles(ink: Color) -> svg::Handle {
    let c = hex(ink);
    let a = ink.a;
    let body = format!(
        r#"<path d="M5.2 0.8 L6.2 4.2 L9.6 5.2 L6.2 6.2 L5.2 9.6 L4.2 6.2 L0.8 5.2 L4.2 4.2 Z M9.6 7.4 L10.1 9.0 L11.7 9.5 L10.1 10.0 L9.6 11.6 L9.1 10.0 L7.5 9.5 L9.1 9.0 Z" fill="{c}" fill-opacity="{a:.3}"/>"#
    );
    handle(body, 12.0, 12.0)
}

/// The Wi-Fi fan (WifiSignalIcon.qml, after SF Symbols' wifi): three
/// parts, the outer two dimmed when the signal is weaker.
pub fn wifi(signal: u8, ink: Color) -> svg::Handle {
    const OUTER: &str = "M 5.4648 25.0352 C 5.9102 25.4805 6.5664 25.4571 6.9882 25.0118 C 12.5195 19.1289 19.8320 16.0352 28.0117 16.0352 C 36.2382 16.0352 43.5742 19.1523 49.0819 25.0352 C 49.4803 25.4336 50.1135 25.4336 50.5354 24.9883 L 53.6525 21.8711 C 54.0274 21.4727 54.0274 20.9571 53.7226 20.5820 C 48.4258 14.0664 38.4648 9.2617 28.0117 9.2617 C 17.5586 9.2617 7.5976 14.0664 2.3007 20.5820 C 1.9726 20.9571 1.9961 21.4727 2.3711 21.8711 Z";
    const MIDDLE: &str = "M 14.8398 34.4336 C 15.3086 34.9258 15.9180 34.8789 16.3633 34.3633 C 19.0820 31.3398 23.4882 29.1602 28.0117 29.2071 C 32.5820 29.1602 36.9648 31.4102 39.7070 34.4336 C 40.1523 34.9023 40.7382 34.9023 41.1836 34.4102 L 44.6758 30.9649 C 45.0507 30.5898 45.0976 30.0977 44.7461 29.6992 C 41.3476 25.5039 35.0429 22.4102 28.0117 22.4102 C 20.9804 22.4102 14.6758 25.5274 11.2773 29.6992 C 10.9258 30.0977 10.9726 30.5664 11.3476 30.9649 Z";
    const WEDGE: &str = "M 28.0117 46.7383 C 28.5039 46.7383 28.9492 46.4805 29.8164 45.6367 L 35.3007 40.3633 C 35.6523 40.0352 35.7226 39.5196 35.4180 39.1211 C 33.9414 37.2227 31.1758 35.5820 28.0117 35.5820 C 24.7773 35.5820 21.9648 37.2930 20.5117 39.2617 C 20.3007 39.5898 20.3711 40.0352 20.7226 40.3633 L 26.2070 45.6367 C 27.0742 46.4805 27.5195 46.7383 28.0117 46.7383 Z";
    let bars = if signal > 66 { 3 } else if signal > 33 { 2 } else { 1 };
    let dim = Color { a: ink.a * 0.32, ..ink };
    let fill = |on: bool| {
        let c = if on { ink } else { dim };
        format!("fill=\"{}\" fill-opacity=\"{:.3}\"", hex(c), c.a)
    };
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 56 56\"><path {} d=\"{OUTER}\"/><path {} d=\"{MIDDLE}\"/><path {} d=\"{WEDGE}\"/></svg>",
        fill(bars >= 3),
        fill(bars >= 2),
        fill(true),
    );
    svg::Handle::from_memory(svg.into_bytes())
}

/// Which way a name bubble's arrow points: at the icon under it
/// (`Down`, a Dock at the bottom) or beside it (`Left`, `Right`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Down,
    Left,
    Right,
}

/// The arrow of a name bubble, `long` px across its base and `deep` px to its
/// tip, filled like the bubble and edged on its two slanted sides only: the
/// base lies over the bubble's own edge and hides it there.
pub fn bubble_arrow(to: Toward, long: f32, deep: f32, fill: Color, edge: Color) -> svg::Handle {
    let (w, h, body) = bubble_arrow_svg(to, long, deep, fill, edge);
    handle(body, w, h)
}

/// [`bubble_arrow`]'s drawing: its size and its SVG body.
fn bubble_arrow_svg(to: Toward, long: f32, deep: f32, fill: Color, edge: Color) -> (f32, f32, String) {
    let (f, e) = (hex(fill), hex(edge));
    let (fa, ea) = (fill.a, edge.a);
    let (w, h, area, sides) = match to {
        Toward::Down => (
            long,
            deep,
            format!("M0 0 L{long} 0 L{} {deep} Z", long / 2.0),
            format!("M0.5 0 L{} {} L{} 0", long / 2.0, deep - 0.5, long - 0.5),
        ),
        Toward::Left => (
            deep,
            long,
            format!("M{deep} 0 L{deep} {long} L0 {} Z", long / 2.0),
            format!("M{deep} 0.5 L0.5 {} L{deep} {}", long / 2.0, long - 0.5),
        ),
        Toward::Right => (
            deep,
            long,
            format!("M0 0 L0 {long} L{deep} {} Z", long / 2.0),
            format!("M0 0.5 L{} {} L0 {}", deep - 0.5, long / 2.0, long - 0.5),
        ),
    };
    let body = format!(
        r#"<path d="{area}" fill="{f}" fill-opacity="{fa}"/><path d="{sides}" fill="none" stroke="{e}" stroke-opacity="{ea}" stroke-width="1" stroke-linejoin="round"/>"#
    );
    (w, h, body)
}

#[cfg(test)]
mod bubble_arrow_tests {
    use super::{Color, Toward, bubble_arrow_svg};

    /// The arrow is as long across its base as asked and as deep to its tip,
    /// pointing the way asked, in the bubble's colours; its edge runs along
    /// the two slanted sides only, never across the base it shares with the
    /// bubble.
    #[test]
    fn the_arrow_points_the_way_asked_with_no_edge_on_its_base() {
        let (fill, edge) = (Color::from_rgb8(0xEC, 0xEC, 0xEE), Color::from_rgba8(0, 0, 0, 0.25));
        let (w, h, body) = bubble_arrow_svg(Toward::Down, 12.0, 6.0, fill, edge);
        assert_eq!((w, h), (12.0, 6.0));
        assert!(body.contains(r#"d="M0 0 L12 0 L6 6 Z""#), "{body}");
        assert!(body.contains(r#"d="M0.5 0 L6 5.5 L11.5 0""#), "the edge: two sides, open at the base: {body}");
        assert!(body.contains(r##"fill="#ececee""##) && body.contains(r#"stroke-opacity="0.25""#), "{body}");
        for to in [Toward::Left, Toward::Right] {
            let (w, h, body) = bubble_arrow_svg(to, 12.0, 6.0, fill, edge);
            assert_eq!((w, h), (6.0, 12.0), "{to:?}");
            assert_eq!(body.matches(" Z").count(), 1, "only the area is closed: {body}");
        }
        let (_, _, left) = bubble_arrow_svg(Toward::Left, 12.0, 6.0, fill, edge);
        assert!(left.contains("L0 6 Z"), "its tip at the left: {left}");
        let (_, _, right) = bubble_arrow_svg(Toward::Right, 12.0, 6.0, fill, edge);
        assert!(right.contains("L6 6 Z"), "its tip at the right: {right}");
    }
}
