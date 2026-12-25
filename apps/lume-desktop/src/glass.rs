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

// After SF Pro, families most Linux systems have: without a match usvg tries
// «serif» (Times New Roman) and, without that either, draws no text at all.
pub const TEXT: &str = "SF Pro Text, Inter, Noto Sans, DejaVu Sans, Liberation Sans";
const DISPLAY: &str = "SF Pro Display, Inter, Noto Sans, DejaVu Sans, Liberation Sans";
const ROUNDED: &str = "SF Pro Rounded, Inter, Noto Sans, DejaVu Sans, Liberation Sans";
/// The families after SF Pro, for the test without it.
#[cfg(test)]
const FALLBACKS: [&str; 4] = ["Inter", "Noto Sans", "DejaVu Sans", "Liberation Sans"];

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
    /// Of the popups' material (F70, [`M`]): its inks, its dial and its rings.
    pub material: bool,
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
    material: false,
};

/// The widgets on the popups' material (F70, decided on 21/12 with the
/// preview's widgets scene), when Settings has Popup transparency: the card
/// is the gray lume-comp tints for ([`material_card`]), corners of 24, no
/// shadow but a short contact one; black ink at 86 % (white at 92 % on the
/// dark glass), the dial with numbers and minute ticks, thinner rings.
pub const M: Params = Params {
    radius: 24.0,
    tint: 0.0,
    sh_y: 0.0,
    sh_blur: 0.0,
    sh_a: 0.0,
    clock_px: 50.0,
    day_px: 40.0,
    day_w: 400,
    ring: 5.0,
    material: true,
    ..A
};

/// The card of the popups' material at a tone: the gray (246 on the light
/// glass, 34 on the dark one, between them while it turns) and how opaque
/// (Popup transparency), in thousandths, and the tone, 0 to 1000.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Material {
    pub grey: u8,
    pub alpha: u16,
    pub tone: u16,
}

impl Material {
    /// From the card's colour and the tone (`lume_ui::palette::PopupGlass`).
    pub fn new(card_grey: f32, opacity: f32, tone: f32) -> Material {
        Material {
            grey: (card_grey.clamp(0.0, 1.0) * 255.0).round() as u8,
            alpha: (opacity.clamp(0.0, 1.0) * 1000.0).round() as u16,
            tone: (tone.clamp(0.0, 1.0) * 1000.0).round() as u16,
        }
    }

    /// What is written on it is light: past half way to the dark glass. The
    /// content is a raster; it changes ink at once, the card turns all the way.
    pub fn dark(&self) -> bool {
        self.tone >= 500
    }
}

/// A number as the preview writes it: rounded to hundredths, as JS's
/// `Math.round` does (halves up), without a trailing `.0`.
pub fn n2(v: f64) -> String {
    let r = (v * 100.0 + 0.5).floor() / 100.0;
    let r = if r == 0.0 { 0.0 } else { r };
    format!("{r}")
}

/// Text for the SVG, in an element or an attribute: XML's five escaped, line
/// breaks and tabs as spaces, and the control characters XML 1.0 refuses
/// (one of them would make the whole document fail to parse) left out.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(' '),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            ch => out.push(ch),
        }
    }
    out
}

/// A colour that can go in an attribute: `#rrggbb`, or a grey.
fn colour(s: &str) -> &str {
    let hex = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    if hex.is_some() { s } else { "#8E8E93" }
}

/// The baseline of a line of `size` in a box `lh` high at `top` (CSS's line box).
fn baseline(top: f64, lh: f64, size: f64) -> f64 {
    top + lh / 2.0 + size * (ASC - (ASC + DESC) / 2.0)
}

pub fn centre(cy: f64, size: f64) -> f64 {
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

fn inks(dark: bool, material: bool) -> Inks {
    if material {
        return material_inks(dark);
    }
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

/// The inks of the popups' material: those of the preview's widgets scene,
/// black at 86 % and 60 % on the light glass, white at 92 % and 65 % on the
/// dark one. The card has none of the rest.
fn material_inks(dark: bool) -> Inks {
    if dark {
        Inks {
            fg: c("#ffffff", 0.92),
            fg2: c("#ffffff", 0.65),
            fg3: c("#ffffff", 0.32),
            red: c("#ff453a", 1.0),
            track: c("#ffffff", 0.14),
            ring: [c("#5aa2da", 1.0), c("#bf5af2", 1.0), c("#ff9f0a", 1.0)],
            bat: c("#30d158", 1.0),
            today: c("#ff453a", 1.0),
            today_fg: c("#ffffff", 1.0),
            glass: &[],
            shadow_k: 0.0,
            edge: 0.0,
            rim_hi: 0.0,
            rim_lo: 0.0,
        }
    } else {
        Inks {
            fg: c("#000000", 0.86),
            fg2: c("#000000", 0.6),
            fg3: c("#000000", 0.3),
            red: c("#ff3b30", 1.0),
            track: c("#000000", 0.1),
            ring: [c("#3e86be", 1.0), c("#bf5af2", 1.0), c("#ff9500", 1.0)],
            bat: c("#34c759", 1.0),
            today: c("#ff3b30", 1.0),
            today_fg: c("#ffffff", 1.0),
            glass: &[],
            shadow_k: 0.0,
            edge: 0.0,
            rim_hi: 0.0,
            rim_lo: 0.0,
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
    Phone,
    Tablet,
    Controller,
    Pen,
    Other,
}

fn glyph(kind: Device, cx: f64, cy: f64, c: Ink) -> String {
    glyph_in(kind, cx, cy, &fill(c), &stroke(c))
}

/// The same, painted with the attributes `f` where it is filled and `s` where
/// it is a line.
pub fn glyph_in(kind: Device, cx: f64, cy: f64, f: &str, s: &str) -> String {
    let (w, h, body) = match kind {
        Device::Laptop => (
            22.0,
            16.0,
            format!(
                "<rect x=\"3\" y=\"1.2\" width=\"16\" height=\"10.6\" rx=\"1.8\" fill=\"none\" {s} stroke-width=\"1.8\"/>\
                 <path d=\"M1 14h20\" fill=\"none\" {s} stroke-width=\"2\" stroke-linecap=\"round\"/>"
            ),
        ),
        Device::Mouse => (
            14.0,
            20.0,
            format!(
                "<rect x=\"1.2\" y=\"1.2\" width=\"11.6\" height=\"17.6\" rx=\"5.8\" fill=\"none\" {s} stroke-width=\"1.8\"/>\
                 <path d=\"M7 4.5v3.5\" fill=\"none\" {s} stroke-width=\"1.8\" stroke-linecap=\"round\"/>"
            ),
        ),
        Device::Keyboard => (
            22.0,
            14.0,
            format!(
                "<rect x=\"1\" y=\"1\" width=\"20\" height=\"12\" rx=\"2.4\" fill=\"none\" {s} stroke-width=\"1.7\"/>\
                 <path d=\"M5 5h.01M8.5 5h.01M12 5h.01M15.5 5h.01M7 9.2h8\" fill=\"none\" {s} stroke-width=\"1.8\" stroke-linecap=\"round\"/>"
            ),
        ),
        Device::Headset => (
            18.0,
            18.0,
            format!(
                "<path d=\"M2 12V9a7 7 0 0 1 14 0v3\" fill=\"none\" {s} stroke-width=\"1.8\" stroke-linecap=\"round\"/>\
                 <rect x=\"1.2\" y=\"10.5\" width=\"4.2\" height=\"6.5\" rx=\"1.6\" {f}/><rect x=\"12.6\" y=\"10.5\" width=\"4.2\" height=\"6.5\" rx=\"1.6\" {f}/>"
            ),
        ),
        Device::Phone | Device::Tablet | Device::Controller | Device::Pen | Device::Other => (
            16.0,
            20.0,
            format!("<rect x=\"1.2\" y=\"1.2\" width=\"13.6\" height=\"17.6\" rx=\"3\" fill=\"none\" {s} stroke-width=\"1.8\"/>"),
        ),
    };
    format!("<g transform=\"translate({} {})\">{body}</g>", n2(cx - w / 2.0), n2(cy - h / 2.0))
}

fn bolt(cx: f64, cy: f64, c: Ink) -> String {
    format!("<g transform=\"translate({} {})\"><path d=\"{BOLT}\" {}/></g>", n2(cx - 4.0), n2(cy - 6.0), fill(c))
}

const BOLT: &str = "M4.8 0 0.6 6.6h3l-.8 5.4 4.6-7H4.2z";

/// The same, in the colour of what it is in.
pub fn bolt_path(cx: f64, cy: f64) -> String {
    format!("<path d=\"{BOLT}\" transform=\"translate({} {})\"/>", n2(cx - 4.0), n2(cy - 6.0))
}

/// `words` with a capital only at the beginning.
pub fn title(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect()).unwrap_or_default()
}

/// The words, and the dates, of `lang`.
pub fn words(lang: Lang) -> &'static Words {
    if lang.words_pt { &PT } else { &EN }
}

pub fn dates(lang: Lang) -> &'static Dates {
    if lang.dates_pt { &PT_DATES } else { &EN_DATES }
}

/// The colours of the processor, the memory and the graphics.
pub fn ring_colours(dark: bool) -> [&'static str; 3] {
    inks(dark, false).ring.map(|c| c.hex)
}

/// At this much or less, a battery is about to end.
pub const LOW: u8 = 20;

/// The machine's own battery and then its devices'.
pub fn every_battery(d: &Shown) -> Vec<Cell> {
    let own = d.own.map(|o| Cell { device: Device::Laptop, pct: o.pct, name: String::new() });
    own.into_iter().chain(d.devices.iter().cloned()).collect()
}

/// `body`, drawn in (x, y, w, h) of a card, as a document of its own.
pub fn piece((x, y, w, h): (f64, f64, f64, f64), defs: &str, body: &str) -> Piece {
    let (x, y, w, h) = even_out(x, y, w, h);
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"{x} {y} {w} {h}\"><defs>{defs}</defs>{body}</svg>");
    Piece { x, y, w, h, svg }
}

/// The names of days and months, as `LC_TIME` says (the bar's rule).
pub struct Dates {
    wd: [&'static str; 7],
    wd_short: [&'static str; 7],
    mo: [&'static str; 12],
    ini: [&'static str; 7],
    pt: bool,
}

const PT_DATES: Dates = Dates {
    wd: ["domingo", "segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado"],
    wd_short: ["DOM", "SEG", "TER", "QUA", "QUI", "SEX", "SÁB"],
    mo: ["janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro", "novembro", "dezembro"],
    ini: ["D", "S", "T", "Q", "Q", "S", "S"],
    pt: true,
};

const EN_DATES: Dates = Dates {
    wd: ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"],
    wd_short: ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"],
    mo: ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"],
    ini: ["S", "M", "T", "W", "T", "F", "S"],
    pt: false,
};

impl Dates {
    pub fn weekday(&self, i: u32) -> &'static str {
        self.wd[i as usize % 7]
    }

    /// The days' initials, Sunday first.
    pub fn initials(&self) -> [&'static str; 7] {
        self.ini
    }

    pub fn short(&self, i: u32) -> &'static str {
        self.wd_short[i as usize % 7]
    }

    pub fn month(&self, m: u32) -> &'static str {
        self.mo[m as usize % 12]
    }

    pub fn long(&self, day: u32, month0: u32) -> String {
        if self.pt { format!("{day} de {}", self.month(month0)) } else { format!("{} {day}", self.month(month0)) }
    }
}

/// The widgets' words, as `LC_MESSAGES` says (the menus' rule).
pub struct Words {
    pub no_events: &'static str,
    pub mem: &'static str,
    pub sys: &'static str,
    pub bat: &'static str,
    charging: &'static str,
    on_battery: &'static str,
    full: &'static str,
    pub no_batteries: &'static str,
    pub no_routines: &'static str,
    battery: &'static str,
    pt: bool,
}

const PT: Words = Words {
    no_events: "Sem eventos hoje",
    mem: "Memória",
    sys: "SISTEMA",
    bat: "BATERIAS",
    charging: "Carregando",
    on_battery: "Na bateria",
    full: "Carregada",
    no_batteries: "Sem baterias",
    no_routines: "Nenhuma rotina do celular ainda",
    battery: "Bateria",
    pt: true,
};

const EN: Words = Words {
    no_events: "No events today",
    mem: "Memory",
    sys: "SYSTEM",
    bat: "BATTERIES",
    charging: "Charging",
    on_battery: "On battery",
    full: "Charged",
    no_batteries: "No batteries",
    no_routines: "No routines from your phone yet",
    battery: "Battery",
    pt: false,
};

impl Words {
    fn device(&self, d: Device) -> &'static str {
        match (d, self.pt) {
            (Device::Mouse, _) => "Mouse",
            (Device::Keyboard, true) => "Teclado",
            (Device::Keyboard, false) => "Keyboard",
            (Device::Headset, true) => "Fone",
            (Device::Headset, false) => "Headset",
            (Device::Laptop, true) => "Notebook",
            (Device::Laptop, false) => "Laptop",
            (Device::Phone, true) => "Celular",
            (Device::Phone, false) => "Phone",
            (Device::Tablet, _) => "Tablet",
            (Device::Controller, true) => "Controle",
            (Device::Controller, false) => "Controller",
            (Device::Pen, true) => "Caneta",
            (Device::Pen, false) => "Pen",
            (Device::Other, _) => self.battery,
        }
    }

    pub fn routines(&self) -> &'static str {
        if self.pt { "ROTINAS" } else { "ROUTINES" }
    }

    /// What the first battery says of itself, and whether it charges.
    pub fn status(&self, main: &Cell, own: Option<Own>, all: &[Cell]) -> (String, bool) {
        match (main.device, own) {
            (Device::Laptop, Some(o)) => {
                ((if o.full { self.full } else if o.charging { self.charging } else { self.on_battery }).to_string(), o.charging && !o.full)
            }
            _ => (self.label(main, all), false),
        }
    }

    /// A battery's name: its kind, or its model when the kind does not say
    /// which one it is (another kind, or two of the same).
    pub fn label(&self, b: &Cell, all: &[Cell]) -> String {
        let model = b.name.trim();
        let twins = all.iter().filter(|o| o.device == b.device).count() > 1;
        // The kind alone says which mouse or keyboard; of the others, there may be any.
        let own_kind = matches!(b.device, Device::Laptop | Device::Mouse | Device::Keyboard | Device::Headset);
        if !model.is_empty() && (!own_kind || twins) { model.to_string() } else { self.device(b.device).to_string() }
    }
}

/// The languages of a widget's words and of its dates, which follow two
/// locale categories (`LC_MESSAGES` and `LC_TIME`), as the bar's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Lang {
    pub words_pt: bool,
    pub dates_pt: bool,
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
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cell {
    pub device: Device,
    pub pct: u8,
    /// UPower's model (empty for the machine's own).
    pub name: String,
}

/// The machine's own battery.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Own {
    pub pct: u8,
    pub charging: bool,
    pub full: bool,
}

/// A routine shown, and how it is now.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Routine {
    /// `<device>/<id>`: who is asked.
    pub key: String,
    pub icon: lume_routines::words::Icon,
    pub name: String,
    pub said: lume_routines::words::Said,
    pub on: On,
}

/// What it runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum On {
    Phone,
    Tablet,
    Computer,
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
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
    pub routines: Vec<Routine>,
    /// It is known that there is none.
    pub no_routines: bool,
    pub events: Vec<Event>,
}

/// What a widget is, for the drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum What {
    Clock,
    Calendar,
    System,
    Battery,
    Routines,
}

/// The card: its shadow, its tint and the light on its edge, in a document
/// `w + 2 MARGIN` by `h + 2 MARGIN`.
pub fn card(w: f64, h: f64, p: &Params, dark: bool) -> String {
    let k = inks(dark, false);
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

/// The card on the popups' material (F70), in a document `w + 2 MARGIN` by
/// `h + 2 MARGIN`: the gray lume-comp's tint counts on, as opaque as Popup
/// transparency, and only the preview's short contact shadow around it
/// (a hairline and two soft ones, 1 to 5 px, kept outside the card so that
/// they do not darken it). The light on the edge is the compositor's lens.
pub fn material_card(w: f64, h: f64, p: &Params, m: &Material) -> String {
    let (ww, hh) = (w + 2.0 * MARGIN, h + 2.0 * MARGIN);
    let path = squircle(w, h, p.radius, p.smooth, 0.0);
    let t = f64::from(m.tone) / 1000.0;
    let lerp = |a: f64, b: f64| a + (b - a) * t;
    // One physical pixel at a scale of 1.5, just outside the card.
    const HAIR: f64 = 2.0 / 3.0;
    let defs = format!(
        "<mask id=\"o\" maskUnits=\"userSpaceOnUse\" x=\"{x}\" y=\"{x}\" width=\"{ww}\" height=\"{hh}\">\
         <rect x=\"{x}\" y=\"{x}\" width=\"{ww}\" height=\"{hh}\" fill=\"#ffffff\"/><path d=\"{path}\" fill=\"#000000\"/></mask>\
         <filter id=\"c1\" x=\"-10%\" y=\"-10%\" width=\"120%\" height=\"120%\"><feGaussianBlur stdDeviation=\"0.75\"/></filter>\
         <filter id=\"c2\" x=\"-10%\" y=\"-10%\" width=\"120%\" height=\"120%\"><feGaussianBlur stdDeviation=\"2.5\"/></filter>",
        x = -MARGIN,
    );
    let body = format!(
        "<g mask=\"url(#o)\"><path d=\"{path}\" fill=\"#000000\" fill-opacity=\"{}\" transform=\"translate(0 2)\" filter=\"url(#c2)\"/>\
         <path d=\"{path}\" fill=\"#000000\" fill-opacity=\"{}\" transform=\"translate(0 {})\" filter=\"url(#c1)\"/>\
         <path d=\"{}\" fill=\"none\" stroke=\"#000000\" stroke-opacity=\"{}\" stroke-width=\"{}\"/></g>\
         <path d=\"{path}\" fill=\"rgb({g},{g},{g})\" fill-opacity=\"{}\"/>",
        n2(lerp(0.06, 0.08)),
        n2(lerp(0.08, 0.10)),
        n2(HAIR),
        squircle(w, h, p.radius, p.smooth, -HAIR / 2.0),
        n2(lerp(0.08, 0.30)),
        n2(HAIR),
        format!("{:.3}", f64::from(m.alpha) / 1000.0).trim_end_matches('0').trim_end_matches('.'),
        g = m.grey,
    );
    document(ww, hh, &defs, &body)
}

/// The deeper shadow of a widget picked up (macOS's): this far down, this
/// soft, this dark on the light glass and on the dark one. It fits in
/// [`MARGIN`]: at the margin's edge its tail is 2 % of it, under 2/255.
pub const LIFT_Y: f64 = 14.0;
pub const LIFT_BLUR: f64 = 26.0;
pub const LIFT_A: f64 = 0.14;
pub const LIFT_A_DARK: f64 = 0.30;

/// What a widget picked up adds to its card's shadow, in the card's
/// document (`w + 2 MARGIN` by `h + 2 MARGIN`): kept outside the card, so
/// that the glass is not darker for it. Shown more or less opaque while it
/// rises and settles.
pub fn lift_shadow(w: f64, h: f64, p: &Params, dark: bool) -> String {
    let (ww, hh) = (w + 2.0 * MARGIN, h + 2.0 * MARGIN);
    let path = squircle(w, h, p.radius, p.smooth, 0.0);
    let defs = format!(
        "<mask id=\"o\" maskUnits=\"userSpaceOnUse\" x=\"{x}\" y=\"{x}\" width=\"{ww}\" height=\"{hh}\">\
         <rect x=\"{x}\" y=\"{x}\" width=\"{ww}\" height=\"{hh}\" fill=\"#ffffff\"/><path d=\"{path}\" fill=\"#000000\"/></mask>\
         <filter id=\"l\" x=\"-50%\" y=\"-50%\" width=\"200%\" height=\"200%\"><feGaussianBlur stdDeviation=\"{}\"/></filter>",
        n2(LIFT_BLUR / 2.0),
        x = -MARGIN,
    );
    let body = format!(
        "<g mask=\"url(#o)\"><path d=\"{path}\" fill=\"#000000\" fill-opacity=\"{}\" transform=\"translate(0 {})\" filter=\"url(#l)\"/></g>",
        n2(if dark { LIFT_A_DARK } else { LIFT_A }),
        n2(LIFT_Y),
    );
    document(ww, hh, &defs, &body)
}

/// Around the outline of where a dragged widget lands, logical px.
pub const OUTLINE_PAD: f64 = 2.0;
/// Its line: this wide, white this opaque (macOS's, light on any wallpaper).
pub const OUTLINE_W: f64 = 2.0;
pub const OUTLINE_A: f64 = 0.6;

/// The outline of where a dragged widget lands: the card's own shape, a
/// light line just inside it, in a document `OUTLINE_PAD` larger than the
/// card on every side.
pub fn outline(w: f64, h: f64, p: &Params) -> String {
    let (ww, hh) = (w + 2.0 * OUTLINE_PAD, h + 2.0 * OUTLINE_PAD);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{ww}\" height=\"{hh}\" viewBox=\"0 0 {ww} {hh}\">\
         <g transform=\"translate({OUTLINE_PAD} {OUTLINE_PAD})\"><path d=\"{}\" fill=\"none\" stroke=\"#ffffff\" stroke-opacity=\"{}\" \
         stroke-width=\"{}\"/></g></svg>",
        squircle(w, h, p.radius, p.smooth, OUTLINE_W / 2.0),
        n2(OUTLINE_A),
        n2(OUTLINE_W),
    )
}

pub fn document(w: f64, h: f64, defs: &str, body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\"><defs>{defs}</defs>\
         <g transform=\"translate({MARGIN} {MARGIN})\">{body}</g></svg>"
    )
}

/// What a widget shows, in a document the size of its card's.
pub fn content(what: What, w: f64, h: f64, p: &Params, d: &Shown, dark: bool, lang: Lang) -> String {
    draw(what, w, h, p, d, dark, lang, false).base
}

/// A part of a widget that changes on its own (a ring and its number, the
/// CPU's line): a small document of its own, at (`x`, `y`) on the card, so
/// that a new number rasterizes that much and not the whole widget.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub svg: String,
}

/// A widget as lume-desktop draws it: what does not change with the
/// numbers, in a document the size of its card's, and the pieces that do.
/// Laid over each other they are [`content`], pixel for pixel: the pieces
/// cover nothing else, and start and end on even logical pixels (whole ones
/// at a scale of 1.5 or 2).
#[derive(Debug, Clone, PartialEq)]
pub struct Parts {
    pub base: String,
    pub pieces: Vec<Piece>,
}

pub fn parts(what: What, w: f64, h: f64, p: &Params, d: &Shown, dark: bool, lang: Lang) -> Parts {
    draw(what, w, h, p, d, dark, lang, true)
}

/// Out to even logical pixels.
fn even_out(x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
    let (x0, y0) = ((x / 2.0).floor() * 2.0, (y / 2.0).floor() * 2.0);
    let (x1, y1) = (((x + w) / 2.0).ceil() * 2.0, ((y + h) / 2.0).ceil() * 2.0);
    (x0, y0, x1 - x0, y1 - y0)
}

#[allow(clippy::too_many_arguments)]
fn draw(what: What, w: f64, h: f64, p: &Params, d: &Shown, dark: bool, lang: Lang, split: bool) -> Parts {
    let k = inks(dark, p.material);
    let (t, dt) = (words(lang), dates(lang));
    let mut pieces = Vec::new();
    // What changes with the numbers: a piece of its own when split, in the
    // document otherwise.
    let mut put = |s: &mut String, defs: &mut String, (x, y, pw, ph): (f64, f64, f64, f64), piece_defs: String, body: String| {
        if split {
            pieces.push(piece((x, y, pw, ph), &piece_defs, &body));
        } else {
            *defs += &piece_defs;
            *s += &body;
        }
    };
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
                s += &dial(&k, dt, d, pad + (iw - dd) / 2.0, pad + (ih - dd) / 2.0, dd, true, p.material);
            } else {
                // On the material, the preview's: a dial a little smaller, 18 in
                // from the side and from the time, the time's line 54 high.
                let (dd, dx) = if p.material { (ih - 8.0, pad + 2.0) } else { (ih, pad) };
                s += &dial(&k, dt, d, dx, pad + (ih - dd) / 2.0, dd, false, p.material);
                let (tl, gap) = if p.material { ((p.clock_px * 1.08 + 0.5).floor(), 4.0) } else { ((p.clock_px + 0.5).floor(), 8.0) };
                let total = tl + gap + 20.0 + 17.0;
                let top = pad + (ih - total) / 2.0;
                let x = dx + dd + pad + 2.0;
                let tracking = format!(" letter-spacing=\"{}\" style=\"font-feature-settings:'calt' 1\"", n2(-p.clock_px * 0.01));
                s += &text(x - 2.0, top, tl, p.clock_px, p.clock_w, DISPLAY, k.fg, &format!("{:02}:{:02}", d.hour, d.minute), "", &tracking);
                s += &text(x, top + tl + gap, 20.0, p.body_px + 3.0, 600, TEXT, k.fg, &esc(dt.weekday(d.weekday)), "", "");
                s += &text(x, top + tl + gap + 20.0, 17.0, p.body_px + 1.0, 500, TEXT, k.fg2, &esc(&dt.long(d.day, d.month0)), "", "");
            }
        }
        What::Calendar => {
            let day_lh = (p.day_px * 1.02 + 0.5).floor();
            let weekday = dt.weekday(d.weekday).split('-').next().unwrap_or_default().to_uppercase();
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
                    let _ = write!(out, "<rect x=\"{}\" y=\"{}\" width=\"3\" height=\"{}\" rx=\"1.5\" {}/>", n2(x), n2(top), n2(bh), fill(c(colour(e.color), 1.0)));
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
                s += &grid(&k, dt, d, p, gx, pad, gw, ih, p.body_px - 1.0, true, cap_lh, &ls);
            } else {
                s += &cap(pad, pad, &weekday, k.red, "");
                s += &text(pad, pad + cap_lh, 24.0, 20.0, 700, DISPLAY, k.fg, &esc(&dt.long(d.day, d.month0)), "", "");
                let (gy, gh) = (pad + cap_lh + 24.0 + 8.0, 160.0);
                s += &grid(&k, dt, d, p, pad, gy, iw, gh, p.body_px, false, cap_lh, &ls);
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
            // On the material the small one is the preview's: rings 45 across
            // (to the middle of their line), under the title, each in the
            // middle of a column 62 wide at either side.
            let small = p.material && !wide;
            let dd = if wide { 64.0 } else if small { 50.0 } else { 66.0 };
            let top = if small { pad + cap_lh + 24.0 } else { bot - (dd + 6.0 + 14.0) };
            let xs: Vec<f64> = if wide {
                (0..items.len()).map(|i| pad + i as f64 * (dd + 14.0)).collect()
            } else if small {
                vec![pad + 31.0 - dd / 2.0, pad + iw - 31.0 - dd / 2.0]
            } else {
                vec![pad, pad + iw - dd]
            };
            let (num, num_lh) = if small { (15.0, 22.0) } else { (16.0, 20.0) };
            for (i, (label, v, col)) in items.iter().enumerate() {
                let body = ring(xs[i], top, dd, p.ring, *v, *col, k.track)
                    + &pct(xs[i] + dd / 2.0, top + dd / 2.0 - num_lh / 2.0, num_lh, num, k.fg, *v, "middle");
                put(&mut s, &mut defs, (xs[i], top, dd, dd), String::new(), body);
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
                let gradient = format!(
                    "<linearGradient id=\"h\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0\" stop-color=\"{c}\" stop-opacity=\"0.35\"/>\
                     <stop offset=\"1\" stop-color=\"{c}\" stop-opacity=\"0\"/></linearGradient>",
                    c = k.ring[0].hex
                );
                let body = format!(
                    "<path d=\"{line}L{},{}L{},{}Z\" fill=\"url(#h)\"/><path d=\"{line}\" fill=\"none\" {} stroke-width=\"1.8\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>",
                    n2(sx + sw),
                    n2(sy + sh),
                    n2(sx),
                    n2(sy + sh),
                    stroke(k.ring[0])
                );
                // The line's stroke reaches 0.9 out of its box.
                put(&mut s, &mut defs, (sx - 1.0, sy - 1.0, sw + 2.0, sh + 2.0), gradient, body);
                s += &text(sx, sy + sh + 6.0, 14.0, p.body_px - 1.0, 600, TEXT, k.fg2, &format!("CPU · {} min", d.history_min), "", "");
            }
        }
        // The gallery has them in `nevoa` alone: here, only what they say.
        What::Routines => {
            for (i, r) in d.routines.iter().take(4).enumerate() {
                let words = format!("{}: {}", r.name, r.said.words);
                s += &text(pad, pad + 28.0 * i as f64, 20.0, p.body_px, 500, TEXT, k.fg, &esc(&words), "", "");
            }
        }
        What::Battery => {
            s += &cap(pad, pad, t.bat, k.fg2, "");
            let col = |pct: u8| if pct <= LOW { k.red } else { k.bat };
            let all = every_battery(d);
            if all.is_empty() {
                s += &text(pad, bot - (p.body_px + 3.0), p.body_px + 3.0, p.body_px, 500, TEXT, k.fg2, &esc(t.no_batteries), "", "");
            } else if w == h {
                let main = &all[0];
                let rows: Vec<&Cell> = all.iter().skip(1).take(2).collect();
                let top = bot - (52.0 + 8.0 + rows.len() as f64 * 20.0);
                s += &ring(pad, top, 52.0, p.ring, main.pct, col(main.pct), k.track);
                s += &glyph(main.device, pad + 26.0, top + 26.0, k.fg);
                s += &pct(pad + 64.0, top + 5.0, 28.0, 26.0, k.fg, main.pct, "");
                let (status, charging) = t.status(main, d.own, &all);
                if charging {
                    s += &bolt(pad + 64.0 + 4.0, top + 33.0 + 7.0, k.fg2);
                }
                s += &text(pad + 64.0 + if charging { 12.0 } else { 0.0 }, top + 33.0, 14.0, p.body_px - 1.0, 500, TEXT, k.fg2, &esc(&status), "", "");
                for (i, b) in rows.iter().enumerate() {
                    let y = top + 52.0 + 8.0 + i as f64 * 20.0;
                    s += &glyph(b.device, pad + 11.0, y + 10.0, k.fg2);
                    s += &fading(&mut defs, pad + 30.0, iw - 30.0 - 40.0, text(pad + 30.0, y, 20.0, p.body_px, 500, TEXT, k.fg, &esc(&t.label(b, &all)), "", ""));
                    s += &pct(pad + iw, y, 20.0, p.body_px, k.fg, b.pct, "end");
                }
            } else {
                let shown: Vec<&Cell> = all.iter().take(4).collect();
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
    Parts { base: document(w + 2.0 * MARGIN, h + 2.0 * MARGIN, &defs, &s), pieces }
}

#[allow(clippy::too_many_arguments)]
fn grid(k: &Inks, t: &Dates, d: &Shown, p: &Params, gx: f64, gy: f64, gw: f64, gh: f64, num_px: f64, title: bool, cap_lh: f64, ls: &str) -> String {
    let weeks = month_grid(d.year, d.month0);
    let head = if title { cap_lh + 2.0 } else { 0.0 };
    let cw = gw / 7.0;
    let row_h = (gh - head - 14.0) / weeks.len().max(1) as f64;
    let dot = row_h.min(cw) - 1.0;
    let mut s = String::new();
    if title {
        s += &text(gx, gy, cap_lh, p.cap_px, 600, TEXT, k.red, &esc(&t.month(d.month0).to_uppercase()), "", ls);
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
                if p.material {
                    // The preview's: a capsule 20 by 18, red from top to bottom.
                    let (tw, th) = (20f64.min(cw), 18f64.min(row_h));
                    let _ = write!(
                        s,
                        "<defs><linearGradient id=\"td\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\"><stop offset=\"0\" stop-color=\"{}\"/>\
                         <stop offset=\"1\" stop-color=\"{}\"/></linearGradient></defs>\
                         <rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"url(#td)\"/>",
                        if k.red.hex == "#ff453a" { "#ff5a50" } else { "#ff5248" },
                        if k.red.hex == "#ff453a" { "#f53d32" } else { "#f2352b" },
                        n2(cx - tw / 2.0),
                        n2(cy - th / 2.0),
                        n2(tw),
                        n2(th),
                        n2(th / 2.0)
                    );
                } else {
                    let _ = write!(s, "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" {}/>", n2(cx), n2(cy), n2(dot / 2.0), fill(k.today));
                }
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

#[allow(clippy::too_many_arguments)]
fn dial(k: &Inks, t: &Dates, d: &Shown, x: f64, y: f64, dd: f64, small: bool, material: bool) -> String {
    let c = dd / 2.0;
    let (cx, cy) = (x + c, y + c);
    if material {
        return material_dial(k, t, d, cx, cy, c, small);
    }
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
            t.short(d.weekday),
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

/// The dial of the popups' material, the preview's (a dial 128 across):
/// minute ticks only, the hours as numbers, two hands from the middle and a
/// red dot on them.
fn material_dial(k: &Inks, t: &Dates, d: &Shown, cx: f64, cy: f64, c: f64, small: bool) -> String {
    let u = c / 64.0;
    let mut s = String::new();
    let tick = Ink { hex: k.fg.hex, a: k.fg.a * 0.45 };
    for i in (0..60).filter(|i| i % 5 != 0) {
        let a = f64::from(i) * std::f64::consts::PI / 30.0;
        let (r1, r2) = (59.0 * u, 55.5 * u);
        let _ = write!(
            s,
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" {} stroke-width=\"1\"/>",
            n2(cx + r1 * a.sin()),
            n2(cy - r1 * a.cos()),
            n2(cx + r2 * a.sin()),
            n2(cy - r2 * a.cos()),
            stroke(tick)
        );
    }
    let nsz = 12.5 * u;
    let nr = 47.0 * u;
    for hr in 1..=12 {
        let a = f64::from(hr) * std::f64::consts::PI / 6.0;
        let _ = write!(
            s,
            "<text x=\"{}\" y=\"{}\" font-family=\"{TEXT}\" font-size=\"{}\" font-weight=\"500\" {} text-anchor=\"middle\">{hr}</text>",
            n2(cx + nr * a.sin()),
            n2(centre(cy - nr * a.cos(), nsz)),
            n2(nsz),
            fill(k.fg)
        );
    }
    if small {
        let sz = (2.0 * c * 0.07 + 0.5).floor();
        let _ = write!(
            s,
            "<text x=\"{}\" y=\"{}\" font-family=\"{TEXT}\" font-size=\"{sz}\" font-weight=\"600\" {} text-anchor=\"middle\">{} {}</text>",
            n2(cx),
            n2(centre(cy - c * 0.4, sz)),
            fill(k.fg2),
            t.short(d.weekday),
            d.day
        );
    }
    let hand = |an: f64, ln: f64, wd: f64| {
        format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" {} stroke-width=\"{}\" stroke-linecap=\"round\"/>",
            n2(cx),
            n2(cy),
            n2(cx + ln * an.sin()),
            n2(cy - ln * an.cos()),
            stroke(k.fg),
            n2(wd)
        )
    };
    let pi = std::f64::consts::PI;
    s += &hand((f64::from(d.hour % 12) + f64::from(d.minute) / 60.0) * pi / 6.0, 30.0 * u, 3.2);
    s += &hand(f64::from(d.minute) * pi / 30.0, 44.0 * u, 2.2);
    let _ = write!(s, "<circle cx=\"{}\" cy=\"{}\" r=\"2.6\" {}/>", n2(cx), n2(cy), fill(k.red));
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
            devices: vec![
                Cell { device: Device::Mouse, pct: 100, name: "MX Anywhere 3S".into() },
                Cell { device: Device::Keyboard, pct: 65, name: "K380".into() },
            ],
            ..Default::default()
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
            for (dark, p) in [(false, &A), (true, &A), (false, &M), (true, &M)] {
                let svg = content(what, w, h, p, &d, dark, PT_ALL);
                assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
                assert_eq!(svg.matches("<text").count(), svg.matches("</text>").count(), "{what:?}");
                assert!(!svg.contains("NaN") && !svg.contains("inf"), "{what:?} {w}×{h}: {svg}");
                parse(&svg);
            }
        }
        assert!(card(360.0, 170.0, &A, false).contains("feGaussianBlur"));
    }

    /// The texts of a tree that came out drawn (usvg flattens each into paths).
    fn text_paths(g: &resvg::usvg::Group) -> usize {
        g.children()
            .iter()
            .map(|n| match n {
                resvg::usvg::Node::Group(g) => text_paths(g),
                resvg::usvg::Node::Text(t) => usize::from(!t.flattened().children().is_empty()),
                _ => 0,
            })
            .sum()
    }

    #[test]
    fn without_sf_pro_the_words_are_still_drawn() {
        use resvg::usvg::{Options, Tree, fontdb};
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let sf: Vec<_> = db.faces().filter(|f| f.families.iter().any(|(n, _)| n.starts_with("SF Pro"))).map(|f| f.id).collect();
        for id in sf {
            db.remove_face(id);
        }
        if !db.faces().any(|f| f.families.iter().any(|(n, _)| FALLBACKS.contains(&n.as_str()))) {
            eprintln!("no fallback family on this machine: nothing to prove here");
            return;
        }
        let opt = Options { fontdb: std::sync::Arc::new(db), ..Default::default() };
        let d = shown();
        for (what, w, h) in [(What::Clock, 360.0, 170.0), (What::Calendar, 360.0, 170.0), (What::System, 170.0, 170.0), (What::Battery, 170.0, 170.0)] {
            let svg = content(what, w, h, &A, &d, false, PT_ALL);
            let tree = Tree::from_str(&svg, &opt).expect("parses");
            let texts = svg.matches("<text").count();
            assert!(texts > 0);
            assert_eq!(text_paths(tree.root()), texts, "{what:?}: every text drawn without SF Pro");
        }
    }

    const PT_ALL: Lang = Lang { words_pt: true, dates_pt: true };
    const EN_ALL: Lang = Lang { words_pt: false, dates_pt: false };
    /// The gr08's: messages in English, dates in Portuguese.
    const GR08: Lang = Lang { words_pt: false, dates_pt: true };

    #[test]
    fn the_words_follow_messages_and_the_dates_time() {
        let d = shown();
        let cal = |l| content(What::Calendar, 360.0, 170.0, &A, &d, false, l);
        assert!(cal(PT_ALL).contains(">SEGUNDA<") && cal(PT_ALL).contains(">DEZEMBRO<") && cal(PT_ALL).contains("Sem eventos hoje"));
        assert!(cal(EN_ALL).contains(">MONDAY<") && cal(EN_ALL).contains(">DECEMBER<") && cal(EN_ALL).contains("No events today"));
        // As the gr08: the day in Portuguese, the words in English.
        assert!(cal(GR08).contains(">SEGUNDA<") && cal(GR08).contains("No events today"));
        let clock = content(What::Clock, 360.0, 170.0, &A, &d, false, GR08);
        assert!(clock.contains("21 de dezembro") && clock.contains("segunda-feira"));
        let sys = content(What::System, 170.0, 170.0, &A, &d, false, GR08);
        assert!(sys.contains(">SYSTEM<") && sys.contains(">Memory<"));
        let bat = content(What::Battery, 170.0, 170.0, &A, &d, false, GR08);
        assert!(bat.contains(">BATTERIES<") && bat.contains("Charging"));
    }

    /// A document as usvg reads it (an empty font list: the XML is what is checked).
    fn parse(svg: &str) -> resvg::usvg::Tree {
        resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).unwrap_or_else(|e| panic!("{e}: {svg}"))
    }

    /// `svg` drawn at 1:1, as alpha by (x, y).
    fn alpha(svg: &str) -> impl Fn(u32, u32) -> u8 + use<> {
        let tree = parse(svg);
        let size = tree.size().to_int_size();
        let mut pixmap = resvg::tiny_skia::Pixmap::new(size.width(), size.height()).unwrap();
        resvg::render(&tree, resvg::tiny_skia::Transform::identity(), &mut pixmap.as_mut());
        move |x, y| pixmap.pixel(x, y).map_or(0, |p| p.alpha())
    }

    #[test]
    fn the_lift_shadow_is_all_outside_the_card_and_deepest_below_it() {
        for (w, h) in [(170.0, 170.0), (360.0, 170.0), (360.0, 360.0)] {
            for (p, dark) in [(&A, false), (&A, true), (&M, false), (&M, true)] {
                let a = alpha(&lift_shadow(w, h, p, dark));
                let (m, cx) = (MARGIN as u32, (MARGIN + w / 2.0) as u32);
                // Never on the glass: its inside, and just inside its edges.
                for (x, y) in [(cx, m + (h / 2.0) as u32), (cx, m + 2), (cx, m + h as u32 - 3), (m + 2, m + (h / 2.0) as u32)] {
                    assert_eq!(a(x, y), 0, "{w}x{h} dark {dark}: shadow on the card at ({x}, {y})");
                }
                // Below the card more than above it (it is cast down), and
                // fading out to nothing at the document's edge.
                let (below, above) = (a(cx, m + h as u32 + 6), a(cx, m - 6));
                assert!(below > above && below > 8, "{w}x{h}: below {below}, above {above}");
                assert!(a(cx, (2.0 * MARGIN + h) as u32 - 1) <= 3, "{w}x{h}: cut at the bottom");
                assert!(a(0, m + (h / 2.0) as u32) <= 3, "{w}x{h}: cut at the left");
            }
        }
    }

    #[test]
    fn the_outline_is_a_thin_light_line_around_an_empty_place() {
        for (w, h) in [(170.0, 170.0), (360.0, 170.0)] {
            let svg = outline(w, h, &A);
            let tree = parse(&svg);
            assert_eq!((tree.size().width(), tree.size().height()), ((w + 2.0 * OUTLINE_PAD) as f32, (h + 2.0 * OUTLINE_PAD) as f32));
            let a = alpha(&svg);
            let (pad, cy) = (OUTLINE_PAD as u32, (OUTLINE_PAD + h / 2.0) as u32);
            // On the card's edge, the line; inside it and outside it, nothing.
            assert!(a(pad, cy) > 100, "no line on the left edge");
            assert!(a(pad + (w / 2.0) as u32, pad) > 100, "no line on the top edge");
            assert_eq!(a(pad + (w / 2.0) as u32, cy), 0, "filled");
            assert_eq!(a(pad + 4, cy), 0, "a thick line");
            assert_eq!(a(0, cy), 0, "outside the card");
        }
    }

    #[test]
    fn every_widget_parses_as_xml_with_events_of_any_text() {
        let mut d = shown();
        let nasty = "<b>&\"quoted\" 'it's'\u{1}\u{8}\u{b}\u{1f} tab\there\u{fffe}";
        d.events = vec![
            Event { start: "09:00".into(), end: "10<30".into(), title: nasty.into(), color: "#FF3B30" },
            Event { start: "11:00".into(), end: "12:00".into(), title: "Daily & review".into(), color: "\"/><rect width=\"9999\"" },
            Event { start: "13:00".into(), end: "14:00".into(), title: "x".into(), color: "#zzzzzz" },
        ];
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
                for lang in [PT_ALL, EN_ALL, GR08] {
                    let svg = content(what, w, h, &A, &d, dark, lang);
                    parse(&svg);
                    assert!(!svg.contains("9999") && !svg.contains("#zzzzzz"), "{what:?}: a colour got through");
                    for piece in parts(what, w, h, &A, &d, dark, lang).pieces {
                        parse(&piece.svg);
                    }
                }
            }
        }
        let cal = content(What::Calendar, 360.0, 360.0, &A, &d, false, PT_ALL);
        assert!(cal.contains("&lt;b&gt;&amp;&quot;quoted&quot; &apos;it&apos;s&apos; tab here"), "{cal}");
        assert!(cal.contains("10&lt;30") && cal.contains("#8E8E93"));
    }

    #[test]
    fn escaping_leaves_out_what_xml_refuses() {
        assert_eq!(esc("a&b<c>d\"e'f"), "a&amp;b&lt;c&gt;d&quot;e&apos;f");
        assert_eq!(esc("x\u{0}\u{7}\u{1b}y\nz\u{ffff}"), "xy z");
        assert_eq!(esc("ação 🔋"), "ação 🔋");
        assert_eq!(colour("#3E86BE"), "#3E86BE");
        for bad in ["red", "#12345", "#1234567", "#12345g", "\"/>", ""] {
            assert_eq!(colour(bad), "#8E8E93", "{bad}");
        }
    }

    #[test]
    fn months_turn_over_with_their_weeks() {
        // December 2026 to January 2027.
        let jan = month_grid(2027, 0);
        assert_eq!(jan[0], [0, 0, 0, 0, 0, 1, 2]);
        assert_eq!(*jan.last().unwrap().iter().max().unwrap(), 31);
        // A leap February, and one that fills four weeks exactly.
        let feb24 = month_grid(2024, 1);
        assert_eq!(feb24[0], [0, 0, 0, 0, 1, 2, 3]);
        assert_eq!(*feb24.last().unwrap().iter().max().unwrap(), 29);
        let feb26 = month_grid(2026, 1);
        assert_eq!(feb26.len(), 4);
        assert_eq!(feb26[3], [22, 23, 24, 25, 26, 27, 28]);
        // Six weeks: August 2026 starts on a Saturday.
        let aug = month_grid(2026, 7);
        assert_eq!(aug.len(), 6);
        assert_eq!(aug[0], [0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(aug[5], [30, 31, 0, 0, 0, 0, 0]);
        // Out of range: nothing, not a panic.
        assert!(month_grid(2026, 12).is_empty());
        let mut d = shown();
        (d.year, d.month0, d.day, d.weekday) = (2026, 7, 31, 1);
        parse(&content(What::Calendar, 360.0, 360.0, &A, &d, false, PT_ALL));
        (d.month0, d.weekday) = (99, 99);
        parse(&content(What::Calendar, 360.0, 170.0, &A, &d, false, PT_ALL));
        parse(&content(What::Clock, 170.0, 170.0, &A, &d, false, PT_ALL));
    }

    #[test]
    fn batteries_are_named_by_kind_or_by_model() {
        let cell = |device, name: &str| Cell { device, pct: 50, name: name.into() };
        let one = [cell(Device::Mouse, "MX Anywhere 3S"), cell(Device::Keyboard, "K380")];
        assert_eq!(EN.label(&one[0], &one), "Mouse");
        assert_eq!(PT.label(&one[1], &one), "Teclado");
        let two = [cell(Device::Mouse, "MX Anywhere 3S"), cell(Device::Mouse, "MX Master 3")];
        assert_eq!(EN.label(&two[1], &two), "MX Master 3");
        let other = [cell(Device::Other, " Pen 2 "), cell(Device::Other, "")];
        assert_eq!(EN.label(&other[0], &other), "Pen 2");
        assert_eq!(PT.label(&other[1], &other), "Bateria");
        // The widget: none, only peripherals, a low one, more than four.
        let mut d = shown();
        let bat = |d: &Shown, w| content(What::Battery, w, 170.0, &A, d, false, EN_ALL);
        d.own = None;
        d.devices.clear();
        assert!(bat(&d, 170.0).contains("No batteries"));
        d.devices = vec![cell(Device::Other, "Pen 2")];
        let s = bat(&d, 170.0);
        assert!(s.contains(">Pen 2<") && !s.contains("No batteries"));
        d.devices = vec![Cell { pct: 12, ..cell(Device::Mouse, "") }];
        assert!(bat(&d, 170.0).contains(inks(false, false).red.hex), "20 % or less is red");
        d.devices = (0..6).map(|i| Cell { pct: 10 * i, ..cell(Device::Keyboard, "") }).collect();
        assert_eq!(bat(&d, 360.0).matches("stroke-dasharray").count(), 3, "four rings at most, the empty one with no arc");
    }

    /// Rasterized as iced does (resvg), with the machine's fonts.
    fn raster(tree: &resvg::usvg::Tree, pixmap: &mut resvg::tiny_skia::Pixmap, x: f32, y: f32) {
        resvg::render(tree, resvg::tiny_skia::Transform::from_translate(x, y), &mut pixmap.as_mut());
    }

    #[test]
    fn the_pieces_over_the_base_are_the_whole_widget() {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        let opt = resvg::usvg::Options { fontdb: std::sync::Arc::new(db), ..Default::default() };
        let d = shown();
        for (what, w, h, look) in [
            (What::System, 170.0, 170.0, &A),
            (What::System, 360.0, 170.0, &A),
            (What::Clock, 360.0, 170.0, &A),
            (What::System, 170.0, 170.0, &M),
            (What::System, 360.0, 170.0, &M),
        ] {
            let (pw, ph) = ((w + 2.0 * MARGIN) as u32, (h + 2.0 * MARGIN) as u32);
            let mut whole = resvg::tiny_skia::Pixmap::new(pw, ph).unwrap();
            raster(&resvg::usvg::Tree::from_str(&content(what, w, h, look, &d, false, GR08), &opt).unwrap(), &mut whole, 0.0, 0.0);
            let p = parts(what, w, h, look, &d, false, GR08);
            assert_eq!(p.pieces.len(), if what == What::System { if w > h { 4 } else { 2 } } else { 0 }, "{what:?}");
            let mut laid = resvg::tiny_skia::Pixmap::new(pw, ph).unwrap();
            raster(&resvg::usvg::Tree::from_str(&p.base, &opt).unwrap(), &mut laid, 0.0, 0.0);
            for piece in &p.pieces {
                assert!(piece.x % 2.0 == 0.0 && piece.y % 2.0 == 0.0 && piece.w % 2.0 == 0.0 && piece.h % 2.0 == 0.0, "{piece:?}");
                let tree = resvg::usvg::Tree::from_str(&piece.svg, &opt).unwrap();
                raster(&tree, &mut laid, (MARGIN + piece.x) as f32, (MARGIN + piece.y) as f32);
            }
            let worst = whole.data().iter().zip(laid.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 1, "{what:?} {w}×{h}: the pieces differ from the whole by {worst}");
        }
    }


    /// F70: on the popups' material the card is the gray lume-comp's tint
    /// counts on, as opaque as Popup transparency, with corners of 24 and only
    /// a short contact shadow, outside it.
    #[test]
    fn on_the_material_the_card_is_the_tinted_gray() {
        assert_eq!(M.radius, 24.0);
        let light = Material::new(246.0 / 255.0, 0.335, 0.0);
        assert_eq!((light.grey, light.alpha, light.dark()), (246, 335, false));
        let svg = material_card(360.0, 170.0, &M, &light);
        parse(&svg);
        assert!(svg.contains("fill=\"rgb(246,246,246)\" fill-opacity=\"0.335\""), "{svg}");
        assert!(svg.contains("mask=\"url(#o)\""), "the shadow is cut out of the card");
        // No opaque shadow: every opacity but the card's is a contact one's.
        let opacities: Vec<f64> = svg
            .split("opacity=\"")
            .skip(1)
            .map(|rest| rest.split('"').next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(opacities.len(), 4);
        assert!(opacities[..3].iter().all(|a| *a <= 0.08), "{opacities:?}");
        let dark = material_card(360.0, 170.0, &M, &Material::new(34.0 / 255.0, 0.335, 1.0));
        assert!(dark.contains("fill=\"rgb(34,34,34)\" fill-opacity=\"0.335\""));
        assert!(!dark.contains("stroke-opacity=\"0.08\"") && dark.contains("stroke-opacity=\"0.3\""), "the dark hairline");
        assert!(Material::new(0.5, 0.335, 0.5).dark());
        // Without the material, the card it was.
        assert!(card(360.0, 170.0, &A, false).contains("feGaussianBlur stdDeviation=\"15\""));
    }

    #[test]
    fn on_the_material_the_widgets_write_with_its_inks() {
        let d = shown();
        let light = content(What::Calendar, 360.0, 170.0, &M, &d, false, EN_ALL);
        assert!(light.contains("fill=\"#000000\" fill-opacity=\"0.86\"") && light.contains("fill=\"#000000\" fill-opacity=\"0.6\""));
        assert!(light.contains("font-size=\"40\" font-weight=\"400\""), "the day as the preview's");
        assert!(light.contains("url(#td)") && !light.contains("<circle"), "today in a red capsule");
        let dark = content(What::Calendar, 360.0, 170.0, &M, &d, true, EN_ALL);
        assert!(dark.contains("fill=\"#ffffff\" fill-opacity=\"0.92\"") && dark.contains("fill=\"#ffffff\" fill-opacity=\"0.65\""));
        assert!(dark.contains("#ff453a"));
        let clock = content(What::Clock, 360.0, 170.0, &M, &d, false, EN_ALL);
        assert_eq!(clock.matches("<line").count(), 48 + 2, "minute ticks and two hands");
        assert!(clock.contains("r=\"2.6\" fill=\"#ff3b30\""));
        let sys = content(What::System, 170.0, 170.0, &M, &d, false, EN_ALL);
        assert!(sys.contains("stroke-width=\"5\"") && sys.contains("stroke=\"#000000\" stroke-opacity=\"0.1\""));
        // Without it, what they were.
        assert!(content(What::Calendar, 360.0, 170.0, &A, &d, false, EN_ALL).contains("#1d1d1f"));
    }

    /// What today draws, byte for byte: every widget, at every size, on both
    /// looks and in both themes, its pieces and its cards, as one number.
    #[test]
    fn today_every_document_is_the_one_it_was() {
        let mut sum = 0xcbf2_9ce4_8422_2325_u64;
        let mut add = |s: &str| {
            for b in s.bytes().chain([0]) {
                sum = (sum ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        let full = shown();
        let none = Shown { own: None, devices: Vec::new(), gpu: None, history: Vec::new(), ..shown() };
        let mut low = Shown { own: Some(Own { pct: 9, charging: false, full: true }), cpu: 0, mem: 100, day: 6, ..shown() };
        low.devices.extend([Device::Headset, Device::Other, Device::Mouse].map(|device| Cell { device, pct: 20, name: "A <b> & c".into() }));
        let other = Shown { own: None, ..low.clone() };
        for (w, h) in [(170.0, 170.0), (360.0, 170.0), (360.0, 360.0)] {
            for (dark, p) in [(false, &A), (true, &A), (false, &M), (true, &M)] {
                for what in [What::Clock, What::Calendar, What::System, What::Battery] {
                    if h > 170.0 && what != What::Calendar {
                        continue;
                    }
                    for (d, lang) in [(&full, PT_ALL), (&full, EN_ALL), (&none, GR08), (&low, EN_ALL), (&other, PT_ALL)] {
                        add(&content(what, w, h, p, d, dark, lang));
                        let split = parts(what, w, h, p, d, dark, lang);
                        add(&split.base);
                        for piece in &split.pieces {
                            add(&format!("{} {} {} {}", piece.x, piece.y, piece.w, piece.h));
                            add(&piece.svg);
                        }
                    }
                }
                add(&lift_shadow(w, h, p, dark));
                add(&outline(w, h, p));
            }
            add(&card(w, h, &A, false));
            add(&card(w, h, &A, true));
            add(&material_card(w, h, &M, &Material::new(246.0 / 255.0, 0.335, 0.0)));
            add(&material_card(w, h, &M, &Material::new(34.0 / 255.0, 1.0, 1.0)));
        }
        assert_eq!(sum, 13_256_926_460_695_389_844);
    }
}
