// SPDX-License-Identifier: GPL-3.0-only
//! The widgets as macOS Tahoe's Liquid Glass draws them: each one is an SVG,
//! its card (shadow, tint, the light on its edge) and its content.
//!
//! This is `docs/widgets/glass-a.js` ported line by line, the preview the
//! look was chosen on: the same markup, so the same pixels. The card is cut
//! as a continuous corner (Figma's corner smoothing); the compositor's glass
//! takes the shape of what is drawn, so the blur behind it is that shape too.
//!
//! The card and the content are two documents: the card only changes with
//! the size and the theme, so its raster is kept (the same bytes are the same
//! handle); the content is drawn again when what it shows changes.

use std::fmt::Write as _;

/// The room around the card for its shadow, logical px.
pub const MARGIN: f64 = 41.0;

// SF Pro (Text, Display, Rounded): hhea ascender 1950, descender 494, of 2048.
const ASC: f64 = 1950.0 / 2048.0;
const DESC: f64 = 494.0 / 2048.0;

const TEXT: &str = "SF Pro Text";
const DISPLAY: &str = "SF Pro Display";
const ROUNDED: &str = "SF Pro Rounded";

/// The numbers of the look (the preview's panel, proposal A).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub radius: f64,
    pub smooth: f64,
    pub pad: f64,
    pub s: f64,
    pub gap: f64,
    pub tint: f64,
    pub rim: f64,
    pub sh_y: f64,
    pub sh_blur: f64,
    pub sh_a: f64,
    pub clock_px: f64,
    pub clock_w: u16,
    pub day_px: f64,
    pub day_w: u16,
    pub cap_px: f64,
    pub body_px: f64,
    pub ring: f64,
}

/// Proposal A as the Gabriel approved it (21/12). The light on its edge
/// (0.9 in the HTML) is the compositor's, with the lens of the
/// `lume_desktop_widget` surfaces (F65): drawn here too, it would double.
pub const A: Params = Params {
    radius: 26.0,
    smooth: 0.6,
    pad: 16.0,
    s: 170.0,
    gap: 20.0,
    tint: 0.30,
    rim: 0.0,
    sh_y: 10.0,
    sh_blur: 30.0,
    sh_a: 0.16,
    clock_px: 54.0,
    clock_w: 600,
    day_px: 42.0,
    day_w: 500,
    cap_px: 11.0,
    body_px: 12.0,
    ring: 7.0,
};

/// A number as the preview writes it: rounded to hundredths, as JS's
/// `Math.round` does (halves up), without a trailing `.0`.
fn n2(v: f64) -> String {
    let r = (v * 100.0 + 0.5).floor() / 100.0;
    let r = if r == 0.0 { 0.0 } else { r };
    format!("{r}")
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The baseline of a line of `size` in a box `lh` high at `top` (CSS's line box).
fn baseline(top: f64, lh: f64, size: f64) -> f64 {
    top + lh / 2.0 + size * (ASC - (ASC + DESC) / 2.0)
}

fn centre(cy: f64, size: f64) -> f64 {
    cy + size * (ASC - (ASC + DESC) / 2.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink {
    hex: &'static str,
    a: f64,
}

const fn c(hex: &'static str, a: f64) -> Ink {
    Ink { hex, a }
}

fn fill(c: Ink) -> String {
    if c.a < 1.0 { format!("fill=\"{}\" fill-opacity=\"{}\"", c.hex, n2(c.a)) } else { format!("fill=\"{}\"", c.hex) }
}

fn stroke(c: Ink) -> String {
    if c.a < 1.0 { format!("stroke=\"{}\" stroke-opacity=\"{}\"", c.hex, n2(c.a)) } else { format!("stroke=\"{}\"", c.hex) }
}

struct Inks {
    fg: Ink,
    fg2: Ink,
    fg3: Ink,
    red: Ink,
    track: Ink,
    ring: [Ink; 3],
    bat: Ink,
    today: Ink,
    today_fg: Ink,
    /// The tint's stops: offset, colour, and what is added to the tint.
    glass: &'static [(f64, &'static str, f64)],
    shadow_k: f64,
    edge: f64,
    rim_hi: f64,
    rim_lo: f64,
}

fn inks(dark: bool) -> Inks {
    if dark {
        Inks {
            fg: c("#f5f5f7", 1.0),
            fg2: c("#ebebf5", 0.62),
            fg3: c("#ebebf5", 0.3),
            red: c("#ff453a", 1.0),
            track: c("#ffffff", 0.14),
            ring: [c("#5aa2da", 1.0), c("#bf5af2", 1.0), c("#ff9f0a", 1.0)],
            bat: c("#30d158", 1.0),
            today: c("#ff453a", 1.0),
            today_fg: c("#ffffff", 1.0),
            glass: &[(0.0, "#3a3a40", 0.10), (1.0, "#1c1c20", 0.02)],
            shadow_k: 2.2,
            edge: 0.25,
            rim_hi: 0.55,
            rim_lo: 0.22,
        }
    } else {
        Inks {
            fg: c("#1d1d1f", 1.0),
            fg2: c("#3c3c43", 0.66),
            fg3: c("#3c3c43", 0.34),
            red: c("#ff3b30", 1.0),
            track: c("#000000", 0.08),
            ring: [c("#3e86be", 1.0), c("#af52de", 1.0), c("#ff9500", 1.0)],
            bat: c("#34c759", 1.0),
            today: c("#ff3b30", 1.0),
            today_fg: c("#ffffff", 1.0),
            glass: &[(0.0, "#ffffff", 0.14), (0.45, "#ffffff", 0.0), (1.0, "#ffffff", -0.05)],
            shadow_k: 1.0,
            edge: 0.06,
            rim_hi: 1.0,
            rim_lo: 0.45,
        }
    }
}

/// The card's outline: a superellipse at each corner, the one the compositor
/// cuts its glass with (`Lens::corner` in lume-comp, F65): it starts
/// `(1 + smooth) * r` in from each side (at most half the shorter one), with
/// the exponent that puts its middle where a circular corner's is. Drawn as
/// 24 straight pieces per corner: under a twentieth of a pixel off.
pub fn squircle(w: f64, h: f64, r: f64, smooth: f64, inset: f64) -> String {
    let (ww, hh) = (w - 2.0 * inset, h - 2.0 * inset);
    let half = ww.min(hh) / 2.0;
    let r = (r - inset).clamp(0.0, half.max(0.0));
    let reach = (r * (1.0 + smooth)).min(half);
    if r <= 0.0 || reach <= 0.0 {
        return format!("M{},{}h{}v{}h{}z", n2(inset), n2(inset), n2(ww), n2(hh), n2(-ww));
    }
    let middle = (1.0 - std::f64::consts::FRAC_1_SQRT_2) * r / reach;
    let e = 2.0 * -(1.0 - middle).log2();
    let (x0, y0, x1, y1) = (inset, inset, inset + ww, inset + hh);
    // From the side (t = 0) to the top or bottom (t = 1), as far in as `reach`.
    let q = |t: f64| {
        let a = t * std::f64::consts::FRAC_PI_2;
        (reach * (1.0 - a.cos().max(0.0).powf(e)), reach * (1.0 - a.sin().max(0.0).powf(e)))
    };
    let mut d = String::new();
    let mut pt = |x: f64, y: f64| {
        d.push(if d.is_empty() { 'M' } else { 'L' });
        d.push_str(&format!("{},{}", n2(x), n2(y)));
    };
    for (sx, sy, up) in [(1.0, 1.0, true), (-1.0, 1.0, false), (-1.0, -1.0, true), (1.0, -1.0, false)] {
        for i in 0..=SEGMENTS {
            let t = if up { i } else { SEGMENTS - i } as f64 / SEGMENTS as f64;
            let (qx, qy) = q(t);
            let x = if sx > 0.0 { x0 + qx } else { x1 - qx };
            let y = if sy > 0.0 { y0 + qy } else { y1 - qy };
            pt(x, y);
        }
    }
    d.push('Z');
    d
}

const SEGMENTS: u32 = 24;

/// One line of text, its box `top` and `lh` high.
#[allow(clippy::too_many_arguments)]
fn text(x: f64, top: f64, lh: f64, size: f64, weight: u16, family: &str, c: Ink, s: &str, anchor: &str, extra: &str) -> String {
    let anchor = if anchor.is_empty() || anchor == "start" { String::new() } else { format!(" text-anchor=\"{anchor}\"") };
    format!(
        "<text x=\"{}\" y=\"{}\" font-family=\"{family}\" font-size=\"{}\" font-weight=\"{weight}\" {}{anchor}{extra}>{s}</text>",
        n2(x),
        n2(baseline(top, lh, size)),
        n2(size),
        fill(c)
    )
}

fn ring(x: f64, y: f64, d: f64, w: f64, pct: u8, col: Ink, track: Ink) -> String {
    let r = (d - w) / 2.0;
    let (cx, cy) = (x + d / 2.0, y + d / 2.0);
    let len = 2.0 * std::f64::consts::PI * r * f64::from(pct.min(100)) / 100.0;
    let mut s = format!(
        "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"none\" {} stroke-width=\"{}\"/>",
        n2(cx),
        n2(cy),
        n2(r),
        stroke(track),
        n2(w)
    );
    if len > 0.0 {
        let _ = write!(
            s,
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"none\" {} stroke-width=\"{}\" stroke-linecap=\"round\" \
             stroke-dasharray=\"{} {}\" transform=\"rotate(-90 {} {})\"/>",
            n2(cx),
            n2(cy),
            n2(r),
            stroke(col),
            n2(w),
            n2(len),
            n2(2.0 * std::f64::consts::PI * r),
            n2(cx),
            n2(cy)
        );
    }
    s
}

/// What a battery belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    Laptop,
    Mouse,
    Keyboard,
    Headset,
    Other,
}

fn glyph(kind: Device, cx: f64, cy: f64, c: Ink) -> String {
    let (w, h, body) = match kind {
        Device::Laptop => (
            22.0,
            16.0,
            format!(
                "<rect x=\"3\" y=\"1.2\" width=\"16\" height=\"10.6\" rx=\"1.8\" fill=\"none\" {s} stroke-width=\"1.8\"/>\
                 <path d=\"M1 14h20\" fill=\"none\" {s} stroke-width=\"2\" stroke-linecap=\"round\"/>",
                s = stroke(c)
            ),
        ),
        Device::Mouse => (
            14.0,
            20.0,
            format!(
                "<rect x=\"1.2\" y=\"1.2\" width=\"11.6\" height=\"17.6\" rx=\"5.8\" fill=\"none\" {s} stroke-width=\"1.8\"/>\
                 <path d=\"M7 4.5v3.5\" fill=\"none\" {s} stroke-width=\"1.8\" stroke-linecap=\"round\"/>",
                s = stroke(c)
            ),
        ),
        Device::Keyboard => (
            22.0,
            14.0,
            format!(
                "<rect x=\"1\" y=\"1\" width=\"20\" height=\"12\" rx=\"2.4\" fill=\"none\" {s} stroke-width=\"1.7\"/>\
                 <path d=\"M5 5h.01M8.5 5h.01M12 5h.01M15.5 5h.01M7 9.2h8\" fill=\"none\" {s} stroke-width=\"1.8\" stroke-linecap=\"round\"/>",
                s = stroke(c)
            ),
        ),
        Device::Headset => (
            18.0,
            18.0,
            format!(
                "<path d=\"M2 12V9a7 7 0 0 1 14 0v3\" fill=\"none\" {s} stroke-width=\"1.8\" stroke-linecap=\"round\"/>\
                 <rect x=\"1.2\" y=\"10.5\" width=\"4.2\" height=\"6.5\" rx=\"1.6\" {f}/><rect x=\"12.6\" y=\"10.5\" width=\"4.2\" height=\"6.5\" rx=\"1.6\" {f}/>",
                s = stroke(c),
                f = fill(c)
            ),
        ),
        Device::Other => (
            16.0,
            20.0,
            format!("<rect x=\"1.2\" y=\"1.2\" width=\"13.6\" height=\"17.6\" rx=\"3\" fill=\"none\" {} stroke-width=\"1.8\"/>", stroke(c)),
        ),
    };
    format!("<g transform=\"translate({} {})\">{body}</g>", n2(cx - w / 2.0), n2(cy - h / 2.0))
}

fn bolt(cx: f64, cy: f64, c: Ink) -> String {
    format!("<g transform=\"translate({} {})\"><path d=\"M4.8 0 0.6 6.6h3l-.8 5.4 4.6-7H4.2z\" {}/></g>", n2(cx - 4.0), n2(cy - 6.0), fill(c))
}

/// The words, in Portuguese or in English.
struct Words {
    wd: [&'static str; 7],
    wd_short: [&'static str; 7],
    mo: [&'static str; 12],
    ini: [&'static str; 7],
    no_events: &'static str,
    mem: &'static str,
    sys: &'static str,
    bat: &'static str,
    charging: &'static str,
    on_battery: &'static str,
    full: &'static str,
    no_batteries: &'static str,
    pt: bool,
}

const PT: Words = Words {
    wd: ["domingo", "segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado"],
    wd_short: ["DOM", "SEG", "TER", "QUA", "QUI", "SEX", "SÁB"],
    mo: ["janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro", "novembro", "dezembro"],
    ini: ["D", "S", "T", "Q", "Q", "S", "S"],
    no_events: "Sem eventos hoje",
    mem: "Memória",
    sys: "SISTEMA",
    bat: "BATERIAS",
    charging: "Carregando",
    on_battery: "Na bateria",
    full: "Carregada",
    no_batteries: "Sem baterias",
    pt: true,
};

const EN: Words = Words {
    wd: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"],
    wd_short: ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"],
    mo: ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
    ini: ["S", "M", "T", "W", "T", "F", "S"],
    no_events: "No events today",
    mem: "Memory",
    sys: "SYSTEM",
    bat: "BATTERIES",
    charging: "Charging",
    on_battery: "On battery",
    full: "Charged",
    no_batteries: "No batteries",
    pt: false,
};

impl Words {
    fn long(&self, day: u32, month: usize) -> String {
        if self.pt { format!("{day} de {}", self.mo[month]) } else { format!("{} {day}", self.mo[month]) }
    }

    fn device(&self, d: Device) -> &'static str {
        match (d, self.pt) {
            (Device::Mouse, _) => "Mouse",
            (Device::Keyboard, true) => "Teclado",
            (Device::Keyboard, false) => "Keyboard",
            (Device::Headset, true) => "Fone",
            (Device::Headset, false) => "Headset",
            (Device::Laptop, true) => "Notebook",
            (Device::Laptop, false) => "Laptop",
            (Device::Other, _) => "",
        }
    }
}

/// The month of (`year`, `month0`), weeks Sunday first, 0 outside it.
pub fn month_grid(year: i32, month0: u32) -> Vec<[u32; 7]> {
    use chrono::{Datelike, NaiveDate};
    let Some(first) = NaiveDate::from_ymd_opt(year, month0 + 1, 1) else { return Vec::new() };
    let off = first.weekday().num_days_from_sunday() as usize;
    let next = if month0 == 11 { NaiveDate::from_ymd_opt(year + 1, 1, 1) } else { NaiveDate::from_ymd_opt(year, month0 + 2, 1) };
    let days = next.map_or(31, |n| (n - first).num_days() as usize);
    let mut weeks = Vec::new();
    let mut wk = [0; 7];
    for i in 0..off + days {
        if i >= off {
            wk[i % 7] = (i - off + 1) as u32;
        }
        if i % 7 == 6 {
            weeks.push(wk);
            wk = [0; 7];
        }
    }
    if wk.iter().any(|d| *d != 0) {
        weeks.push(wk);
    }
    weeks
}

/// A battery shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cell {
    pub device: Device,
    pub pct: u8,
}

/// The machine's own battery.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Own {
    pub pct: u8,
    pub charging: bool,
    pub full: bool,
}

/// An event of the day.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Event {
    pub start: String,
    pub end: String,
    pub title: String,
    pub color: &'static str,
}

/// What a widget shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shown {
    pub year: i32,
    /// 0 to 11.
    pub month0: u32,
    pub day: u32,
    /// 0 is Sunday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub cpu: u8,
    pub mem: u8,
    pub gpu: Option<u8>,
    /// The CPU over the last minutes, oldest first, and how many minutes.
    pub history: Vec<u8>,
    pub history_min: u32,
    pub own: Option<Own>,
    pub devices: Vec<Cell>,
    pub events: Vec<Event>,
}

/// What a widget is, for the drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    Clock,
    Calendar,
    System,
    Battery,
}

/// The card: its shadow, its tint and the light on its edge, in a document
/// `w + 2 MARGIN` by `h + 2 MARGIN`.
pub fn card(w: f64, h: f64, p: &Params, dark: bool) -> String {
    let k = inks(dark);
    let (ww, hh) = (w + 2.0 * MARGIN, h + 2.0 * MARGIN);
    let path = squircle(w, h, p.radius, p.smooth, 0.0);
    let ang = 165f64.to_radians();
    let (dx, dy) = (ang.sin(), -ang.cos());
    let len = (w * dx).abs() + (h * dy).abs();
    let stops: String = k
        .glass
        .iter()
        .map(|(o, col, da)| format!("<stop offset=\"{}\" stop-color=\"{col}\" stop-opacity=\"{}\"/>", n2(*o), n2((p.tint + da).clamp(0.0, 1.0))))
        .collect();
    let defs = format!(
        "<filter id=\"s\" x=\"-50%\" y=\"-50%\" width=\"200%\" height=\"200%\"><feGaussianBlur stdDeviation=\"{}\"/></filter>\
         <filter id=\"e\" x=\"-10%\" y=\"-10%\" width=\"120%\" height=\"120%\"><feGaussianBlur stdDeviation=\"1\"/></filter>\
         <linearGradient id=\"g\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\">{stops}</linearGradient>\
         <linearGradient id=\"r\" gradientUnits=\"userSpaceOnUse\" x1=\"0\" y1=\"0\" x2=\"{w}\" y2=\"{h}\">\
         <stop offset=\"0\" stop-color=\"#ffffff\" stop-opacity=\"{}\"/><stop offset=\"0.32\" stop-color=\"#ffffff\" stop-opacity=\"{}\"/>\
         <stop offset=\"0.68\" stop-color=\"#ffffff\" stop-opacity=\"{}\"/><stop offset=\"1\" stop-color=\"#ffffff\" stop-opacity=\"{}\"/></linearGradient>",
        n2(p.sh_blur / 2.0),
        n2(w / 2.0 - dx * len / 2.0),
        n2(h / 2.0 - dy * len / 2.0),
        n2(w / 2.0 + dx * len / 2.0),
        n2(h / 2.0 + dy * len / 2.0),
        n2(k.rim_hi * p.rim),
        n2(k.rim_lo * p.rim * 0.35),
        n2(k.rim_lo * p.rim * 0.3),
        n2(k.rim_hi * p.rim * 0.75),
    );
    let body = format!(
        "<path d=\"{path}\" fill=\"#000000\" fill-opacity=\"{}\" transform=\"translate(0 {})\" filter=\"url(#s)\"/>\
         <path d=\"{path}\" fill=\"#000000\" fill-opacity=\"{}\" filter=\"url(#e)\"/>\
         <path d=\"{path}\" fill=\"url(#g)\"/>",
        n2((p.sh_a * k.shadow_k).min(0.6)),
        n2(p.sh_y),
        n2(k.edge),
    );
    // The light on the edge, unless the compositor draws it (`rim` 0).
    let body = if p.rim > 0.0 {
        format!(
            "{body}<path d=\"{}\" fill=\"none\" stroke=\"url(#r)\" stroke-width=\"1\"/>\
             <path d=\"{}\" fill=\"none\" stroke=\"#ffffff\" stroke-opacity=\"{}\" stroke-width=\"1\"/>",
            squircle(w, h, p.radius, p.smooth, 0.5),
            squircle(w, h, p.radius, p.smooth, 1.5),
            n2(0.12 * p.rim),
        )
    } else {
        body
    };
    document(ww, hh, &defs, &body)
}

fn document(w: f64, h: f64, defs: &str, body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><defs>{defs}</defs>\
         <g transform=\"translate({MARGIN} {MARGIN})\">{body}</g></svg>"
    )
}

/// What a widget shows, in a document the size of its card's.
pub fn content(what: What, w: f64, h: f64, p: &Params, d: &Shown, dark: bool, pt: bool) -> String {
    let k = inks(dark);
    let t = if pt { &PT } else { &EN };
    let pad = p.pad;
    let (iw, ih) = (w - 2.0 * pad, h - 2.0 * pad);
    let bot = pad + ih;
    let cap_lh = (p.cap_px * 1.25 + 0.5).floor();
    let ls = format!(" letter-spacing=\"{}\" style=\"font-feature-settings:'calt' 1\"", n2(p.cap_px * 0.04));
    let cap = |x: f64, top: f64, s: &str, c: Ink, anchor: &str| text(x, top, cap_lh, p.cap_px, 600, TEXT, c, &esc(s), anchor, &ls);
    let mut defs = String::new();
    let mut s = String::new();
    let mut clips = 0;

    // A title that may not fit fades out over its last 14 px.
    let mut fading = |defs: &mut String, x: f64, width: f64, inner: String| {
        let id = format!("f{clips}");
        clips += 1;
        let _ = write!(
            defs,
            "<linearGradient id=\"{id}g\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"0\" x2=\"{}\" y2=\"0\"><stop offset=\"0\" stop-color=\"#ffffff\"/>\
             <stop offset=\"1\" stop-color=\"#ffffff\" stop-opacity=\"0\"/></linearGradient>\
             <mask id=\"{id}\" maskUnits=\"userSpaceOnUse\" x=\"{}\" y=\"0\" width=\"{}\" height=\"{h}\"><rect x=\"{}\" y=\"0\" width=\"{}\" height=\"{h}\" fill=\"url(#{id}g)\"/></mask>",
            n2(x + width - 14.0),
            n2(x + width),
            n2(x),
            n2(width),
            n2(x),
            n2(width)
        );
        format!("<g mask=\"url(#{id})\">{inner}</g>")
    };
    let pct = |x: f64, top: f64, lh: f64, size: f64, c: Ink, v: u8, anchor: &str| {
        text(x, top, lh, size, 600, ROUNDED, c, &format!("{v}<tspan font-size=\"{}\">%</tspan>", n2(size * 0.62)), anchor, "")
    };

    match what {
        What::Clock => {
            if w == h {
                let dd = iw.min(ih);
                s += &dial(&k, t, d, pad + (iw - dd) / 2.0, pad + (ih - dd) / 2.0, dd, true);
            } else {
                let dd = ih;
                s += &dial(&k, t, d, pad, pad, dd, false);
                let tl = (p.clock_px + 0.5).floor();
                let total = tl + 8.0 + 20.0 + 17.0;
                let top = pad + (ih - total) / 2.0;
                let x = pad + dd + pad + 2.0;
                let tracking = format!(" letter-spacing=\"{}\" style=\"font-feature-settings:'calt' 1\"", n2(-p.clock_px * 0.01));
                s += &text(x - 2.0, top, tl, p.clock_px, p.clock_w, DISPLAY, k.fg, &format!("{:02}:{:02}", d.hour, d.minute), "", &tracking);
                s += &text(x, top + tl + 8.0, 20.0, p.body_px + 3.0, 600, TEXT, k.fg, &esc(t.wd[d.weekday as usize]), "", "");
                s += &text(x, top + tl + 28.0, 17.0, p.body_px + 1.0, 500, TEXT, k.fg2, &esc(&t.long(d.day, d.month0 as usize)), "", "");
            }
        }
        What::Calendar => {
            let day_lh = (p.day_px * 1.02 + 0.5).floor();
            let weekday = t.wd[d.weekday as usize].split('-').next().unwrap_or_default().to_uppercase();
            let tracking = format!(" letter-spacing=\"{}\" style=\"font-feature-settings:'calt' 1\"", n2(-p.day_px * 0.01));
            let today = |x: f64| {
                cap(x, pad, &weekday, k.red, "")
                    + &text(x - 1.0, pad + cap_lh + 2.0, day_lh, p.day_px, p.day_w, DISPLAY, k.fg, &d.day.to_string(), "", &tracking)
            };
            let mut events = |defs: &mut String, x: f64, col_w: f64, n: usize, compact: bool, y0: f64| {
                let ev: Vec<&Event> = d.events.iter().take(n).collect();
                let bh = 2.0 * p.body_px + 5.0;
                let gap = if compact { 5.0 } else { 7.0 };
                if ev.is_empty() {
                    let top = if compact { bot - (p.body_px + 3.0) } else { y0 + gap };
                    return text(x, top, p.body_px + 3.0, p.body_px, 500, TEXT, k.fg2, &esc(t.no_events), "", "");
                }
                let mut out = String::new();
                let count = ev.len() as f64;
                for (i, e) in ev.iter().enumerate() {
                    let i = i as f64;
                    let top = if compact { bot - count * (bh + gap) + gap + i * (bh + gap) } else { y0 + gap + i * (bh + gap) };
                    let _ = write!(out, "<rect x=\"{}\" y=\"{}\" width=\"3\" height=\"{}\" rx=\"1.5\" {}/>", n2(x), n2(top), n2(bh), fill(c(e.color, 1.0)));
                    out += &fading(defs, x + 10.0, col_w - 10.0, text(x + 10.0, top, p.body_px + 3.0, p.body_px, 600, TEXT, k.fg, &esc(&e.title), "", ""));
                    out += &text(
                        x + 10.0,
                        top + p.body_px + 3.0,
                        p.body_px + 2.0,
                        p.body_px - 1.0,
                        500,
                        TEXT,
                        k.fg2,
                        &format!("{}–{}", esc(&e.start), esc(&e.end)),
                        "",
                        "",
                    );
                }
                out
            };
            if w == h && w < 2.0 * p.s {
                s += &today(pad);
                s += &events(&mut defs, pad, iw, 1, true, 0.0);
            } else if h < 2.0 * p.s {
                let lw = ((iw - pad) * 0.47).floor();
                let (gx, gw) = (pad + lw + pad, iw - pad - lw);
                s += &today(pad);
                s += &events(&mut defs, pad, lw, 2, true, 0.0);
                s += &grid(&k, t, d, p, gx, pad, gw, ih, p.body_px - 1.0, true, cap_lh, &ls);
            } else {
                s += &cap(pad, pad, &weekday, k.red, "");
                s += &text(pad, pad + cap_lh, 24.0, 20.0, 700, DISPLAY, k.fg, &esc(&t.long(d.day, d.month0 as usize)), "", "");
                let (gy, gh) = (pad + cap_lh + 24.0 + 8.0, 160.0);
                s += &grid(&k, t, d, p, pad, gy, iw, gh, p.body_px, false, cap_lh, &ls);
                let _ = write!(s, "<rect x=\"{pad}\" y=\"{}\" width=\"{}\" height=\"1\" {}/>", n2(gy + gh + 8.0), n2(iw), fill(k.track));
                s += &events(&mut defs, pad, iw, 3, false, gy + gh + 9.0);
            }
        }
        What::System => {
            s += &cap(pad, pad, t.sys, k.fg2, "");
            let wide = w > h;
            let mut items: Vec<(&str, u8, Ink)> = vec![("CPU", d.cpu, k.ring[0]), (t.mem, d.mem, k.ring[1])];
            if wide && let Some(gpu) = d.gpu {
                items.push(("GPU", gpu, k.ring[2]));
            }
            let dd = if wide { 64.0 } else { 66.0 };
            let top = bot - (dd + 6.0 + 14.0);
            let xs: Vec<f64> = if wide { (0..items.len()).map(|i| pad + i as f64 * (dd + 14.0)).collect() } else { vec![pad, pad + iw - dd] };
            for (i, (label, v, col)) in items.iter().enumerate() {
                s += &ring(xs[i], top, dd, p.ring, *v, *col, k.track);
                s += &pct(xs[i] + dd / 2.0, top + dd / 2.0 - 10.0, 20.0, 16.0, k.fg, *v, "middle");
                s += &text(xs[i] + dd / 2.0, top + dd + 6.0, 14.0, p.body_px - 1.0, 600, TEXT, k.fg2, &esc(label), "middle", "");
            }
            if wide {
                let n = items.len() as f64;
                let rw = n * dd + (n - 1.0) * 14.0;
                let (sx, sw, sh) = (pad + rw + pad, iw - rw - pad, dd + 4.0);
                let sy = bot - (sh + 6.0 + 14.0);
                let hist: Vec<u8> = if d.history.len() > 1 { d.history.clone() } else { vec![d.cpu, d.cpu] };
                let last = (hist.len() - 1) as f64;
                let mut line = String::new();
                for (i, v) in hist.iter().enumerate() {
                    let x = sx + i as f64 * sw / last;
                    let y = sy + sh - f64::from(*v) / 100.0 * (sh - 4.0) - 2.0;
                    let _ = write!(line, "{}{},{}", if i == 0 { 'M' } else { 'L' }, n2(x), n2(y));
                }
                let _ = write!(
                    defs,
                    "<linearGradient id=\"h\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0\" stop-color=\"{c}\" stop-opacity=\"0.35\"/>\
                     <stop offset=\"1\" stop-color=\"{c}\" stop-opacity=\"0\"/></linearGradient>",
                    c = k.ring[0].hex
                );
                let _ = write!(s, "<path d=\"{line}L{},{}L{},{}Z\" fill=\"url(#h)\"/>", n2(sx + sw), n2(sy + sh), n2(sx), n2(sy + sh));
                let _ = write!(s, "<path d=\"{line}\" fill=\"none\" {} stroke-width=\"1.8\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>", stroke(k.ring[0]));
                s += &text(sx, sy + sh + 6.0, 14.0, p.body_px - 1.0, 600, TEXT, k.fg2, &format!("CPU · {} min", d.history_min), "", "");
            }
        }
        What::Battery => {
            s += &cap(pad, pad, t.bat, k.fg2, "");
            let col = |pct: u8| if pct <= 20 { k.red } else { k.bat };
            let mut all: Vec<Cell> = d.own.map(|o| Cell { device: Device::Laptop, pct: o.pct }).into_iter().collect();
            all.extend(d.devices.iter().copied());
            if all.is_empty() {
                s += &text(pad, bot - (p.body_px + 3.0), p.body_px + 3.0, p.body_px, 500, TEXT, k.fg2, &esc(t.no_batteries), "", "");
            } else if w == h {
                let main = all[0];
                let rows: Vec<Cell> = all.iter().skip(1).take(2).copied().collect();
                let top = bot - (52.0 + 8.0 + rows.len() as f64 * 20.0);
                s += &ring(pad, top, 52.0, p.ring, main.pct, col(main.pct), k.track);
                s += &glyph(main.device, pad + 26.0, top + 26.0, k.fg);
                s += &pct(pad + 64.0, top + 5.0, 28.0, 26.0, k.fg, main.pct, "");
                let (status, charging) = match (main.device, d.own) {
                    (Device::Laptop, Some(o)) => (if o.full { t.full } else if o.charging { t.charging } else { t.on_battery }, o.charging && !o.full),
                    _ => (t.device(main.device), false),
                };
                if charging {
                    s += &bolt(pad + 64.0 + 4.0, top + 33.0 + 7.0, k.fg2);
                }
                s += &text(pad + 64.0 + if charging { 12.0 } else { 0.0 }, top + 33.0, 14.0, p.body_px - 1.0, 500, TEXT, k.fg2, &esc(status), "", "");
                for (i, b) in rows.iter().enumerate() {
                    let y = top + 52.0 + 8.0 + i as f64 * 20.0;
                    s += &glyph(b.device, pad + 11.0, y + 10.0, k.fg2);
                    s += &fading(&mut defs, pad + 30.0, iw - 30.0 - 40.0, text(pad + 30.0, y, 20.0, p.body_px, 500, TEXT, k.fg, &esc(t.device(b.device)), "", ""));
                    s += &pct(pad + iw, y, 20.0, p.body_px, k.fg, b.pct, "end");
                }
            } else {
                let shown: Vec<Cell> = all.iter().take(4).copied().collect();
                let n = shown.len() as f64;
                let col_w = 84.0;
                let gap = (iw - n * col_w) / n;
                let top = bot - (64.0 + 6.0 + 16.0);
                for (i, b) in shown.iter().enumerate() {
                    let x = pad + gap / 2.0 + i as f64 * (col_w + gap);
                    s += &ring(x + 10.0, top, 64.0, p.ring, b.pct, col(b.pct), k.track);
                    s += &glyph(b.device, x + 42.0, top + 32.0, k.fg);
                    s += &pct(x + 42.0, top + 70.0, 16.0, p.body_px + 1.0, k.fg, b.pct, "middle");
                }
            }
        }
    }
    document(w + 2.0 * MARGIN, h + 2.0 * MARGIN, &defs, &s)
}

#[allow(clippy::too_many_arguments)]
fn grid(k: &Inks, t: &Words, d: &Shown, p: &Params, gx: f64, gy: f64, gw: f64, gh: f64, num_px: f64, title: bool, cap_lh: f64, ls: &str) -> String {
    let weeks = month_grid(d.year, d.month0);
    let head = if title { cap_lh + 2.0 } else { 0.0 };
    let cw = gw / 7.0;
    let row_h = (gh - head - 14.0) / weeks.len().max(1) as f64;
    let dot = row_h.min(cw) - 1.0;
    let mut s = String::new();
    if title {
        s += &text(gx, gy, cap_lh, p.cap_px, 600, TEXT, k.red, &esc(&t.mo[d.month0 as usize].to_uppercase()), "", ls);
    }
    for (i, c) in t.ini.iter().enumerate() {
        let col = if i == 0 || i == 6 { k.fg3 } else { k.fg2 };
        s += &text(gx + cw * (i as f64 + 0.5), gy + head, 14.0, p.cap_px - 1.5, 600, TEXT, col, c, "middle", "");
    }
    for (r, wk) in weeks.iter().enumerate() {
        for (i, n) in wk.iter().enumerate() {
            if *n == 0 {
                continue;
            }
            let cx = gx + cw * (i as f64 + 0.5);
            let cy = gy + head + 14.0 + row_h * (r as f64 + 0.5);
            let (weight, col) = if *n == d.day {
                let _ = write!(s, "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" {}/>", n2(cx), n2(cy), n2(dot / 2.0), fill(k.today));
                (700, k.today_fg)
            } else {
                (500, if i == 0 || i == 6 { k.fg2 } else { k.fg })
            };
            let _ = write!(
                s,
                "<text x=\"{}\" y=\"{}\" font-family=\"{TEXT}\" font-size=\"{}\" font-weight=\"{weight}\" {} text-anchor=\"middle\">{n}</text>",
                n2(cx),
                n2(centre(cy, num_px)),
                n2(num_px),
                fill(col)
            );
        }
    }
    s
}

fn dial(k: &Inks, t: &Words, d: &Shown, x: f64, y: f64, dd: f64, small: bool) -> String {
    let c = dd / 2.0;
    let (cx, cy) = (x + c, y + c);
    let mut s = String::new();
    for i in 0..60 {
        let a = f64::from(i) * std::f64::consts::PI / 30.0;
        let hour = i % 5 == 0;
        let (r1, r2) = (c - 3.0, c - if hour { 9.0 } else { 6.0 });
        let _ = write!(
            s,
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" {} stroke-width=\"{}\" stroke-linecap=\"round\"/>",
            n2(cx + r1 * a.sin()),
            n2(cy - r1 * a.cos()),
            n2(cx + r2 * a.sin()),
            n2(cy - r2 * a.cos()),
            stroke(if hour { k.fg2 } else { k.fg3 }),
            if hour { "1.6" } else { "0.9" }
        );
    }
    let nsz = (dd * 0.1 + 0.5).floor();
    let nr = c - 12.0 - nsz * 0.78;
    for hr in 1..=12 {
        let a = f64::from(hr) * std::f64::consts::PI / 6.0;
        let _ = write!(
            s,
            "<text x=\"{}\" y=\"{}\" font-family=\"{ROUNDED}\" font-size=\"{nsz}\" font-weight=\"600\" {} text-anchor=\"middle\">{hr}</text>",
            n2(cx + nr * a.sin()),
            n2(centre(cy - nr * a.cos(), nsz)),
            fill(k.fg)
        );
    }
    if small {
        let sz = (dd * 0.07 + 0.5).floor();
        let _ = write!(
            s,
            "<text x=\"{}\" y=\"{}\" font-family=\"{TEXT}\" font-size=\"{sz}\" font-weight=\"600\" {} text-anchor=\"middle\" letter-spacing=\"{}\" style=\"font-feature-settings:'calt' 1\">{} {}</text>",
            n2(cx),
            n2(centre(cy - dd * 0.2, sz)),
            fill(k.fg2),
            n2(sz * 0.04),
            t.wd_short[d.weekday as usize],
            d.day
        );
    }
    let hand = |an: f64, ln: f64, wd: &str| {
        format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" {} stroke-width=\"{wd}\" stroke-linecap=\"round\"/>",
            n2(cx - 7.0 * an.sin()),
            n2(cy + 7.0 * an.cos()),
            n2(cx + ln * an.sin()),
            n2(cy - ln * an.cos()),
            stroke(k.fg)
        )
    };
    let pi = std::f64::consts::PI;
    s += &hand((f64::from(d.hour % 12) + f64::from(d.minute) / 60.0) * pi / 6.0, c * 0.5, "4.6");
    s += &hand(f64::from(d.minute) * pi / 30.0, c * 0.74, "3.2");
    let _ = write!(
        s,
        "<circle cx=\"{}\" cy=\"{}\" r=\"4\" {}/><circle cx=\"{}\" cy=\"{}\" r=\"1.6\" {}/>",
        n2(cx),
        n2(cy),
        fill(k.fg),
        n2(cx),
        n2(cy),
        fill(k.red)
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_the_preview_writes_them() {
        assert_eq!(n2(12.0), "12");
        assert_eq!(n2(12.345), "12.35");
        assert_eq!(n2(-0.001), "0");
        assert_eq!(n2(0.125), "0.13");
        assert_eq!(n2(-2.5), "-2.5");
    }

    #[test]
    fn the_corner_is_continuous_and_closes() {
        let p = squircle(170.0, 170.0, 26.0, 0.6, 0.0);
        // From the left side, `(1 + 0.6) * 26` down, to the top as far in.
        assert!(p.starts_with("M0,41.6L"), "{p}");
        assert!(p.contains("L41.6,0L"), "{p}");
        // Its middle where a circular corner's is, as in the HTML (glass-a.js).
        assert!(p.contains("L7.62,7.62L") && p.contains("L162.38,7.62L"), "{p}");
        assert!(p.ends_with('Z'));
        assert_eq!(p.matches('L').count(), 4 * 25 - 1);
        // No room for the whole smoothing: still a closed shape.
        assert!(squircle(30.0, 30.0, 26.0, 0.6, 0.0).ends_with('Z'));
        assert!(squircle(10.0, 10.0, 0.0, 0.6, 0.0).ends_with('z'));
    }

    #[test]
    fn a_line_of_text_sits_where_css_puts_it() {
        // 14 px line, 11 px text: the baseline 7 + 11 × 0.355 below the top.
        assert!((baseline(16.0, 14.0, 11.0) - 26.91).abs() < 0.01);
    }

    #[test]
    fn december_2026_starts_on_tuesday() {
        let weeks = month_grid(2026, 11);
        assert_eq!(weeks[0], [0, 0, 1, 2, 3, 4, 5]);
        assert_eq!(weeks.len(), 5);
        assert_eq!(weeks[4][4], 31);
    }

    fn shown() -> Shown {
        Shown {
            year: 2026,
            month0: 11,
            day: 21,
            weekday: 1,
            hour: 9,
            minute: 18,
            cpu: 41,
            mem: 49,
            gpu: Some(12),
            history: vec![30, 41],
            history_min: 2,
            own: Some(Own { pct: 96, charging: true, full: false }),
            devices: vec![Cell { device: Device::Mouse, pct: 100 }, Cell { device: Device::Keyboard, pct: 65 }],
            events: Vec::new(),
        }
    }

    #[test]
    fn every_widget_is_one_well_formed_document() {
        let d = shown();
        for (what, w, h) in [
            (What::Clock, 170.0, 170.0),
            (What::Clock, 360.0, 170.0),
            (What::Calendar, 170.0, 170.0),
            (What::Calendar, 360.0, 170.0),
            (What::Calendar, 360.0, 360.0),
            (What::System, 170.0, 170.0),
            (What::System, 360.0, 170.0),
            (What::Battery, 170.0, 170.0),
            (What::Battery, 360.0, 170.0),
        ] {
            for dark in [false, true] {
                let svg = content(what, w, h, &A, &d, dark, true);
                assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
                assert_eq!(svg.matches("<text").count(), svg.matches("</text>").count(), "{what:?}");
                assert!(!svg.contains("NaN") && !svg.contains("inf"), "{what:?} {w}×{h}: {svg}");
            }
        }
        assert!(card(360.0, 170.0, &A, false).contains("feGaussianBlur"));
    }

    #[test]
    fn the_words_follow_the_language() {
        let d = shown();
        assert!(content(What::Calendar, 360.0, 170.0, &A, &d, false, true).contains(">SEGUNDA<"));
        assert!(content(What::Calendar, 360.0, 170.0, &A, &d, false, true).contains(">DEZEMBRO<"));
        assert!(content(What::Calendar, 360.0, 170.0, &A, &d, false, false).contains(">MONDAY<"));
        assert!(content(What::Clock, 360.0, 170.0, &A, &d, false, true).contains("21 de dezembro"));
    }
}
