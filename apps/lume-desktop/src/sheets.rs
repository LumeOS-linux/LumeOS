// SPDX-License-Identifier: GPL-3.0-only
//! The widgets in the visual `nevoa`: the shell's own sheets, with what they
//! show in its inks, its accent and thin bars. What each one shows, its sizes
//! and its corners on the desk are those of `glass.rs`, whose documents they
//! are made as: a card, what does not change, and the pieces that do.

use std::fmt::Write as _;

use cosmic::iced::Color;
use lume_ui::palette::{Palette, Place};
use lume_ui::text::Style;
use lume_ui::tokens;

use crate::devices;
use crate::glass::{self, Cell, Device, Lang, MARGIN, Parts, Shown, What, centre, esc, month_grid, n2, squircle, title};

/// A colour as a document has it: its channels, and its alpha in thousandths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Paint([u8; 3], u16);

impl Paint {
    fn new(c: Color) -> Paint {
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Paint([byte(c.r), byte(c.g), byte(c.b)], (c.a.clamp(0.0, 1.0) * 1000.0).round() as u16)
    }

    /// One written `#rrggbb`.
    fn hex(c: &str) -> Paint {
        let at = |i: usize| c.get(i..i + 2).and_then(|v| u8::from_str_radix(v, 16).ok()).unwrap_or_default();
        Paint([at(1), at(3), at(5)], 1000)
    }

    fn of(self, what: &str) -> String {
        let ([r, g, b], a) = (self.0, f64::from(self.1) / 1000.0);
        format!("{what}=\"#{r:02x}{g:02x}{b:02x}\" {what}-opacity=\"{a}\"")
    }

    fn fill(self) -> String {
        self.of("fill")
    }

    fn stroke(self) -> String {
        self.of("stroke")
    }
}

/// A shadow under a card: how far down, how soft, its colour.
type Shade = (i32, i32, Paint);

/// What a widget is drawn on and with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Look {
    pub dark: bool,
    corner: i32,
    fill: Paint,
    line: Paint,
    shades: [Shade; 2],
    ink: Paint,
    ink_2: Paint,
    ink_3: Paint,
    accent: Paint,
    on_accent: Paint,
    /// The accent as it is seen on the card by itself: the minutes' hand.
    mark: Paint,
    line_on: Paint,
    track: Paint,
    good: Paint,
    bad: Paint,
    /// The processor's, the memory's and the graphics'.
    load: [Paint; 3],
    /// The Control Center's tile: its fill, its line, and what is written on
    /// it of a routine doing something now, and of one that waits.
    tile: [Paint; 4],
}

/// Halves of a pixel, for the shadows to be compared.
fn halves(v: f32) -> i32 {
    (v * 2.0).round() as i32
}

impl Look {
    /// Of a widget on the desk: a sheet of its own, on glass (`palette` is the
    /// look its surface has, `ink` that of the tone it goes to: what is written
    /// changes at once, the sheet turns all the way) or with nothing shown
    /// through.
    pub fn desk(palette: Palette, ink: Palette) -> Look {
        let p = palette.on_sheet();
        let radius = glass::M.radius as f32;
        let fill = if p.place == Place::Solid { p.sheet.solid } else { p.card.bg };
        Look::new(&p, &ink.on_sheet(), radius, fill, p.sheet.line)
    }

    /// Of a preview in the gallery: a card on its sheet, whose palette this is.
    pub fn preview(palette: Palette) -> Look {
        let p = palette.on_card();
        let fill = if p.place == Place::Solid { p.sheet.card_solid } else { p.sheet.card };
        Look::new(&p, &p, tokens::now().sheet.card_radius, fill, p.sheet.line)
    }

    /// What its content is drawn with, for one drawn again only when that
    /// changes: not the card, which turns from tone to tone.
    pub fn written(&self) -> impl std::hash::Hash + use<> {
        let l = *self;
        (l.dark, l.load, [l.ink, l.ink_2, l.ink_3, l.accent, l.on_accent, l.mark, l.line_on, l.track, l.good, l.bad], l.tile)
    }

    fn new(p: &Palette, ink: &Palette, radius: f32, fill: Color, line: Color) -> Look {
        let t = &tokens::now().sheet;
        // As sheets one beside the other: what a card casts, not a popup's
        // shadow, which would fall on the widget next to it.
        let shades = [
            (halves(t.card_shadow_y), halves(t.card_shadow_blur), Paint::new(p.sheet.card_shadow)),
            (halves(t.card_contact_y), halves(t.card_contact_blur), Paint::new(p.sheet.card_contact)),
        ];
        let [cpu, memory, graphics] = glass::ring_colours(p.dark).map(Paint::hex);
        // Today's orange is not seen on a light sheet.
        let graphics = if p.dark { graphics } else { Paint::new(p.mark.warm) };
        Look {
            dark: p.dark,
            corner: halves(radius),
            fill: Paint::new(fill),
            line: Paint::new(line),
            shades,
            ink: Paint::new(ink.fg),
            ink_2: Paint::new(ink.fg_subtle),
            ink_3: Paint::new(ink.control.ink_3),
            accent: Paint::new(ink.accent),
            on_accent: Paint::new(ink.control.on_accent),
            mark: Paint::new(ink.mark()),
            line_on: Paint::new(p.control.line),
            track: Paint::new(p.control.fill_2),
            good: Paint::new(p.success),
            bad: Paint::new(p.danger),
            load: [cpu, memory, graphics],
            tile: {
                let plate = if ink.place == Place::Solid { ink.sheet.card_solid } else { ink.sheet.card };
                [plate, ink.sheet.line, ink.on_soft(ink.success, plate), ink.on_soft(ink.warn, plate)].map(Paint::new)
            },
        }
    }
}

/// The card, in a document `w + 2 MARGIN` by `h + 2 MARGIN`: its shadows, cut
/// out of it, its line just outside it, and its fill.
pub fn card(w: f64, h: f64, look: &Look) -> String {
    let (ww, hh) = (w + 2.0 * MARGIN, h + 2.0 * MARGIN);
    let (radius, smooth) = (f64::from(look.corner) / 2.0, glass::M.smooth);
    let path = squircle(w, h, radius, smooth, 0.0);
    let half = tokens::now().sheet.line_w / 2.0;
    let mut defs = format!(
        "<mask id=\"o\" maskUnits=\"userSpaceOnUse\" x=\"{x}\" y=\"{x}\" width=\"{ww}\" height=\"{hh}\">\
         <rect x=\"{x}\" y=\"{x}\" width=\"{ww}\" height=\"{hh}\" fill=\"white\"/><path d=\"{path}\" fill=\"black\"/></mask>",
        x = -MARGIN,
    );
    let mut cast = String::new();
    for (i, (y, blur, colour)) in look.shades.iter().enumerate() {
        let _ = write!(
            defs,
            "<filter id=\"s{i}\" x=\"-20%\" y=\"-20%\" width=\"140%\" height=\"140%\"><feGaussianBlur stdDeviation=\"{}\"/></filter>",
            n2(f64::from(*blur) / 4.0)
        );
        let _ = write!(cast, "<path d=\"{path}\" {} transform=\"translate(0 {})\" filter=\"url(#s{i})\"/>", colour.fill(), n2(f64::from(*y) / 2.0));
    }
    let line = format!(
        "<path d=\"{}\" fill=\"none\" {} stroke-width=\"{}\"/>",
        squircle(w, h, radius, smooth, -f64::from(half)),
        look.line.stroke(),
        n2(2.0 * f64::from(half))
    );
    glass::document(ww, hh, &defs, &format!("<g mask=\"url(#o)\">{cast}{line}</g><path d=\"{path}\" {}/>", look.fill.fill()))
}

/// The outline of where a dragged widget lands: light, between two thin dark
/// lines, so that it is seen on any wallpaper; as large as today's.
pub fn outline(w: f64, h: f64, palette: &Palette) -> String {
    use glass::{OUTLINE_A, OUTLINE_PAD as PAD, OUTLINE_W};
    let (ww, hh) = (w + 2.0 * PAD, h + 2.0 * PAD);
    let path = squircle(w, h, glass::M.radius, glass::M.smooth, OUTLINE_W / 2.0);
    let dark = Paint::new(Color { a: OUTLINE_A as f32, ..palette.bar.get(true).veil });
    let line = |c: Paint, wide: f64| format!("<path d=\"{path}\" fill=\"none\" {} stroke-width=\"{}\"/>", c.stroke(), n2(wide));
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{ww}\" height=\"{hh}\" viewBox=\"0 0 {ww} {hh}\">\
         <g transform=\"translate({PAD} {PAD})\">{}{}</g></svg>",
        line(dark, 2.0 * OUTLINE_W),
        line(Paint::new(palette.picture.ink), OUTLINE_W),
    )
}

/// How a line of text is placed on its `x`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Start,
    Middle,
    End,
}

/// The inner margin, and the bars.
const PAD: f64 = glass::A.pad;
const BAR_H: f64 = 6.0;
const BAR_GAP: f64 = 5.0;
/// Of a system widget's bars, and of what is to the left in a medium one.
const COLUMN: f64 = 142.0;

/// A line of text in a style, its box `top` down.
fn line(x: f64, top: f64, style: Style, weight: u16, c: Paint, s: &str, at: At) -> String {
    sized(x, top + high(style) / 2.0, size_of(style), weight, c, s, at)
}

/// The same with its middle at `cy`.
fn sized(x: f64, cy: f64, size: f64, weight: u16, c: Paint, s: &str, at: At) -> String {
    based(x, centre(cy, size), size, weight, c, s, at)
}

/// The same with its letters standing at `y`.
fn based(x: f64, y: f64, size: f64, weight: u16, c: Paint, s: &str, at: At) -> String {
    let anchor = match at {
        At::Start => "start",
        At::Middle => "middle",
        At::End => "end",
    };
    format!(
        "<text x=\"{}\" y=\"{}\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{weight}\" {} text-anchor=\"{anchor}\">{}</text>",
        n2(x),
        n2(y),
        glass::TEXT,
        n2(size),
        c.fill(),
        esc(s)
    )
}

/// The styles' own sizes, whatever the letters' size in Settings is: a widget
/// is as large as it was put, and its words with it.
fn size_of(style: Style) -> f64 {
    f64::from(style.token(tokens::now()).size)
}

fn high(style: Style) -> f64 {
    f64::from(style.token(tokens::now()).line)
}

/// A thin bar `v` hundredths full.
fn bar(x: f64, y: f64, w: f64, v: u8, colour: Paint, track: Paint) -> String {
    let full = w * f64::from(v.min(100)) / 100.0;
    let of = |w: f64, c: Paint| {
        format!("<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{BAR_H}\" rx=\"{}\" {}/>", n2(x), n2(y), n2(w), n2(BAR_H / 2.0), c.fill())
    };
    // Never narrower than its round end is.
    if v == 0 { of(w, track) } else { of(w, track) + &of(full.max(BAR_H), colour) }
}

/// A battery's kind, `size` tall and wide around (`cx`, `cy`).
fn device(kind: Device, cx: f64, cy: f64, size: f64, c: Paint) -> String {
    format!(
        "<path transform=\"translate({} {}) scale({})\" fill-rule=\"evenodd\" d=\"{}\" {}/>",
        n2(cx - size / 2.0),
        n2(cy - size / 2.0),
        size / devices::DRAWN,
        devices::path(kind),
        c.fill()
    )
}

/// The batteries that fit in `most`, as they come, and how many do not. The
/// machine's own is always there; of the others, the ones nearer their end.
fn nearer_their_end(mut all: Vec<Cell>, most: usize) -> (Vec<Cell>, usize) {
    let left = all.len().saturating_sub(most);
    for _ in 0..left {
        // The fullest, and of two as full the last one.
        let fullest = all.iter().enumerate().filter(|(_, b)| b.device != Device::Laptop).max_by_key(|(i, b)| (b.pct, *i));
        let Some(at) = fullest.map(|(i, _)| i) else { break };
        all.remove(at);
    }
    (all, left)
}

/// What a widget shows, as `glass::parts` has it.
pub fn parts(what: What, w: f64, h: f64, look: &Look, d: &Shown, lang: Lang) -> Parts {
    let t = glass::words(lang);
    let dt = glass::dates(lang);
    let (iw, bot) = (w - 2.0 * PAD, h - PAD);
    let (mut s, mut pieces) = (String::new(), Vec::new());
    let heading = |s: &str| line(PAD, PAD, Style::Subheadline, 600, look.ink_2, &title(s), At::Start);
    match what {
        What::Clock if w == h => {
            s += &dial(look, d, w / 2.0, h / 2.0, COLUMN, Some(&format!("{} {}", dt.short(d.weekday), d.day)));
        }
        What::Clock => {
            let across = h - 2.0 * PAD;
            s += &dial(look, d, PAD + across / 2.0, h / 2.0, across, None);
            let x = PAD + across + 20.0;
            let time = glass::M.clock_px;
            let time_h = (time * 1.08).round();
            let top = (h - (time_h + high(Style::Title3) + high(Style::Body))) / 2.0;
            s += &sized(x, top + time_h / 2.0, time, glass::M.clock_w, look.ink, &format!("{:02}:{:02}", d.hour, d.minute), At::Start);
            s += &line(x, top + time_h, Style::Title3, 600, look.ink, dt.weekday(d.weekday), At::Start);
            s += &line(x, top + time_h + high(Style::Title3), Style::Body, 400, look.ink_2, &dt.long(d.day, d.month0), At::Start);
        }
        What::Calendar => {
            let weekday = title(dt.weekday(d.weekday).split('-').next().unwrap_or_default());
            let month = title(dt.month(d.month0));
            // The desktop has no events to show: no calendar of its own.
            let none = |s: &mut String| *s += &line(PAD, bot - high(Style::Callout), Style::Callout, 500, look.ink_2, t.no_events, At::Start);
            // The day, large, and what goes beside it, from wherever it ends.
            let day = glass::A.day_px;
            let row = 38.0;
            let mid = PAD + row / 2.0;
            let beside = |cy: f64, style: Style, weight: u16, c: Paint, words: &str, back: &str| {
                let size = size_of(style);
                format!(
                    "<text x=\"{}\" y=\"{}\" font-family=\"{f}\"><tspan font-size=\"{}\" font-weight=\"{}\" {back}>{}</tspan>\
                     <tspan dx=\"9\" dy=\"{}\" font-size=\"{}\" font-weight=\"{weight}\" {}>{}</tspan></text>",
                    n2(PAD),
                    n2(centre(mid, day)),
                    n2(day),
                    glass::A.day_w,
                    d.day,
                    n2(centre(cy, size) - centre(mid, day)),
                    n2(size),
                    c.fill(),
                    esc(words),
                    f = glass::TEXT,
                )
            };
            let ink = look.ink.fill();
            if h < 2.0 * glass::A.s {
                s += &beside(mid, Style::Headline, 600, look.ink_2, &weekday, &ink);
                none(&mut s);
                if w > h {
                    let x = PAD + COLUMN + 18.0;
                    s += &line(x, PAD, Style::Subheadline, 600, look.ink_2, &month, At::Start);
                    let top = PAD + high(Style::Subheadline);
                    s += &days(look, dt.initials(), d, (x, top, w - PAD - x, bot - top), false);
                }
            } else {
                let (one, two) = (high(Style::Headline), high(Style::Callout));
                let top = mid - (one + two) / 2.0;
                s += &beside(top + one / 2.0, Style::Headline, 600, look.ink, &weekday, &ink);
                // The month under it: the day again, unseen, for where it ends.
                s += &beside(top + one + two / 2.0, Style::Callout, 400, look.ink_2, &month, "fill=\"none\"");
                none(&mut s);
                let rule = bot - high(Style::Callout) - 10.0;
                let _ = write!(s, "<rect x=\"{PAD}\" y=\"{}\" width=\"{}\" height=\"1\" {}/>", n2(rule), n2(iw), look.line_on.fill());
                let top = PAD + row + 8.0;
                s += &days(look, dt.initials(), d, (PAD, top, iw, rule - 6.0 - top), true);
            }
        }
        What::System => {
            s += &heading(t.sys);
            let wide = w > h;
            let colours = look.load;
            let mut items = vec![("CPU", d.cpu, colours[0]), (t.mem, d.mem, colours[1])];
            if wide && let Some(gpu) = d.gpu {
                items.push(("GPU", gpu, colours[2]));
            }
            let one = high(Style::Callout) + BAR_GAP + BAR_H;
            let gap = if !wide { 14.0 } else if items.len() > 2 { 8.0 } else { 16.0 };
            let across = if wide { COLUMN } else { iw };
            let mut y = bot - (items.len() as f64 * (one + gap) - gap);
            for (name, v, colour) in items {
                s += &line(PAD, y, Style::Callout, 500, look.ink_2, name, At::Start);
                // The number and its bar are what changes: from half way, past the name.
                let number = line(PAD + across, y, Style::Callout, 600, look.ink, &format!("{v}%"), At::End);
                pieces.push(glass::piece((PAD + across - 40.0, y, 40.0, high(Style::Callout)), "", &number));
                let level = bar(PAD, y + high(Style::Callout) + BAR_GAP, across, v, colour, look.track);
                pieces.push(glass::piece((PAD, y + high(Style::Callout) + BAR_GAP, across, BAR_H), "", &level));
                y += one + gap;
            }
            if wide {
                let (x, ch) = (PAD + COLUMN + 20.0, 86.0);
                let cw = w - PAD - x;
                let caption = bot - high(Style::Subheadline);
                let top = caption - 6.0 - ch;
                s += &line(x, caption, Style::Subheadline, 500, look.ink_2, &format!("CPU · {} min", d.history_min), At::Start);
                for y in [top, top + (ch - 1.0) / 2.0, top + ch - 1.0] {
                    let _ = write!(s, "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"1\" {}/>", n2(x), n2(y), n2(cw), look.line_on.fill());
                }
                let past: Vec<u8> = if d.history.len() > 1 { d.history.clone() } else { vec![d.cpu, d.cpu] };
                let step = cw / (past.len() - 1) as f64;
                let at = |v: u8| top + ch - f64::from(v.min(100)) / 100.0 * ch;
                let mut path = String::new();
                for (i, v) in past.iter().enumerate() {
                    let _ = write!(path, "{}{},{}", if i == 0 { 'M' } else { 'L' }, n2(x + i as f64 * step), n2(at(*v)));
                }
                let under = Paint(colours[0].0, 120);
                let body = format!(
                    "<path d=\"{path}L{},{b}L{},{b}Z\" {}/><path d=\"{path}\" fill=\"none\" {} stroke-width=\"1.25\" stroke-linejoin=\"round\"/>",
                    n2(x + cw),
                    n2(x),
                    under.fill(),
                    colours[0].stroke(),
                    b = n2(top + ch),
                );
                pieces.push(glass::piece((x, top - 1.0, cw, ch + 2.0), "", &body));
            }
        }
        What::Routines => {
            if d.no_routines {
                s += &heading(t.routines());
                s += &line(PAD, bot - high(Style::Callout), Style::Callout, 500, look.ink_2, t.no_routines, At::Start);
            }
            for (r, at) in d.routines.iter().zip(routine_cells(w, h)) {
                s += &routine(look, r, at);
            }
        }
        What::Battery => {
            s += &heading(t.bat);
            let colour = |pct: u8| if pct <= glass::LOW { look.bad } else { look.good };
            let every = glass::every_battery(d);
            let (all, left) = nearer_their_end(every.clone(), if w == h { 3 } else { 4 });
            if left > 0 {
                s += &line(w - PAD, PAD, Style::Subheadline, 600, look.ink_2, &format!("+{left}"), At::End);
            }
            if all.is_empty() {
                s += &line(PAD, bot - high(Style::Callout), Style::Callout, 500, look.ink_2, t.no_batteries, At::Start);
            } else if w == h {
                batteries_small(&mut s, look, d, &all, &every, t, bot, iw, colour);
            } else if let [b] = &all[..] {
                s += &device(b.device, PAD + 28.0, 80.0, 56.0, look.ink);
                s += &based(88.0, 81.0, size_of(Style::Title1), 600, look.ink, &format!("{}%", b.pct), At::Start);
                s += &status(look, d, t, b, &every, 88.0, 99.0, Style::Callout, w - PAD - 88.0);
                s += &bar(PAD, 132.0, iw, b.pct, colour(b.pct), look.track);
            } else {
                let (each, gap) = match all.len() {
                    2 => (154.0, 20.0),
                    3 => (96.0, 20.0),
                    _ => (70.0, 16.0),
                };
                for (i, b) in all.iter().enumerate() {
                    let x = PAD + i as f64 * (each + gap);
                    s += &device(b.device, x + each / 2.0, 67.0, 44.0, look.ink);
                    s += &based(x + each / 2.0, 115.0, size_of(Style::Title3), 600, look.ink, &format!("{}%", b.pct), At::Middle);
                    s += &bar(x, 134.0, each, b.pct, colour(b.pct), look.track);
                }
            }
        }
    }
    Parts { base: glass::document(w + 2.0 * MARGIN, h + 2.0 * MARGIN, "", &s), pieces }
}

/// What a battery says of itself, with a bolt while it charges, standing at `y`.
#[allow(clippy::too_many_arguments)]
fn status(look: &Look, d: &Shown, t: &glass::Words, b: &Cell, every: &[Cell], x: f64, y: f64, style: Style, room: f64) -> String {
    let (words, charging) = t.status(b, d.own, every);
    let size = size_of(style);
    let (mut s, mut from) = (String::new(), x);
    if charging {
        let mid = y - centre(0.0, size);
        s += &format!("<g {}>{}</g>", look.ink_2.fill(), glass::bolt_path(x + 4.0, mid));
        from += 11.0;
    }
    s + &based(from, y, size, 500, look.ink_2, &cut(&words, room - (from - x), size), At::Start)
}

/// The first one with its bar, and two more under it.
#[allow(clippy::too_many_arguments)]
fn batteries_small(s: &mut String, look: &Look, d: &Shown, all: &[Cell], every: &[Cell], t: &glass::Words, bot: f64, iw: f64, colour: impl Fn(u8) -> Paint) {
    let main = &all[0];
    let rest = &all[1..];
    let pct = format!("{}%", main.pct);
    if rest.is_empty() {
        *s += &device(main.device, PAD + 22.0, 64.0, 44.0, look.ink);
        *s += &based(PAD, 113.0, size_of(Style::Title1), 600, look.ink, &pct, At::Start);
        *s += &status(look, d, t, main, every, PAD, 129.0, Style::Subheadline, iw);
        *s += &bar(PAD, 144.0, iw, main.pct, colour(main.pct), look.track);
        return;
    }
    let (picture, row) = (36.0, 21.0);
    let head = high(Style::Title1) + high(Style::Subheadline);
    let top = bot - (head + 7.0 + BAR_H + 6.0 + rest.len() as f64 * row) - if rest.len() == 1 { 12.0 } else { 0.0 };
    *s += &device(main.device, PAD + picture / 2.0, top + head / 2.0, picture, look.ink);
    let x = 62.0;
    *s += &line(x, top, Style::Title1, 600, look.ink, &pct, At::Start);
    let y = centre(top + high(Style::Title1) + high(Style::Subheadline) / 2.0, size_of(Style::Subheadline));
    *s += &status(look, d, t, main, every, x, y, Style::Subheadline, PAD + iw - x);
    *s += &bar(PAD, top + head + 7.0, iw, main.pct, colour(main.pct), look.track);
    for (i, b) in rest.iter().enumerate() {
        let mid = top + head + 7.0 + BAR_H + 6.0 + (i as f64 + 0.5) * row;
        let size = size_of(Style::Callout);
        *s += &device(b.device, PAD + 9.0, mid, 18.0, look.ink_2);
        // As long as it may be before the number.
        let name = cut(&t.label(b, every), iw - 23.0 - 40.0, size);
        *s += &sized(39.0, mid, size, 500, look.ink, &name, At::Start);
        *s += &sized(PAD + iw, mid, size, 600, look.ink, &format!("{}%", b.pct), At::End);
    }
}

/// Where the four routines of a medium widget are: each is a button.
pub fn routine_cells(w: f64, h: f64) -> [(f64, f64, f64, f64); 4] {
    const EDGE: f64 = 12.0;
    const GAP: f64 = 8.0;
    let (cw, ch) = ((w - 2.0 * EDGE - GAP) / 2.0, (h - 2.0 * EDGE - GAP) / 2.0);
    [0, 1, 2, 3].map(|i| (EDGE + f64::from(i % 2) * (cw + GAP), EDGE + f64::from(i / 2) * (ch + GAP), cw, ch))
}

/// `svg` in a square of `side` at (`x`, `y`), in `c`.
fn symbol(svg: &str, x: f64, y: f64, side: f64, c: Paint) -> String {
    let (x, y, side) = (n2(x), n2(y), n2(side));
    svg.trim().replacen("<svg ", &format!("<svg x=\"{x}\" y=\"{y}\" width=\"{side}\" height=\"{side}\" {} ", c.fill()), 1)
}

/// One, as the Control Center's tiles: its symbol on its square, lit while it
/// is on, with what it runs on at the corner; its name and how it is.
fn routine(look: &Look, r: &glass::Routine, (x, y, w, h): (f64, f64, f64, f64)) -> String {
    use lume_routines::words::{Icon, Tone};
    const DISC: f64 = 38.0;
    const SEAL: f64 = 16.0;
    let [plate, edge, now, waits] = look.tile;
    let icon = match r.icon {
        Icon::Airplane => include_str!("../assets/routines/airplane.svg"),
        Icon::Battery => include_str!("../assets/routines/battery_saver.svg"),
        Icon::Speed => include_str!("../assets/routines/speedometer.svg"),
        Icon::Wallpaper => include_str!("../assets/routines/image.svg"),
        Icon::Routine => include_str!("../assets/routines/auto_mode.svg"),
    };
    let on = match r.on {
        glass::On::Phone => include_str!("../assets/routines/device_phone_portrait.svg"),
        glass::On::Tablet => include_str!("../assets/routines/device_tablet_portrait.svg"),
        glass::On::Computer => include_str!("../assets/routines/desktopcomputer.svg"),
    };
    let (fill, ink) = if r.said.lit { (look.accent, look.on_accent) } else { (look.track, look.ink) };
    let (radius, control) = (f64::from(tokens::now().sheet.card_radius), f64::from(tokens::now().control.radius));
    let (dx, dy) = (x + 11.0, y + (h - DISC) / 2.0);
    // Its line outside its fill, as a card's.
    let mut s = format!(
        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" {}/>\
         <rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"none\" {} stroke-width=\"1\"/>\
         <rect x=\"{}\" y=\"{}\" width=\"{DISC}\" height=\"{DISC}\" rx=\"{}\" {}/>",
        n2(x),
        n2(y),
        n2(w),
        n2(h),
        n2(radius),
        plate.fill(),
        n2(x - 0.5),
        n2(y - 0.5),
        n2(w + 1.0),
        n2(h + 1.0),
        n2(radius + 0.5),
        edge.stroke(),
        n2(dx),
        n2(dy),
        n2(control),
        fill.fill(),
    );
    s += &symbol(icon, dx + (DISC - 20.0) / 2.0, dy + (DISC - 20.0) / 2.0, 20.0, ink);
    let (cx, cy) = (dx + DISC - 3.0, dy + DISC - 3.0);
    let solid = Paint(look.fill.0, 1000);
    let _ = write!(
        s,
        "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" {} {} stroke-width=\"1\"/>",
        n2(cx),
        n2(cy),
        n2(SEAL / 2.0),
        solid.fill(),
        edge.stroke()
    );
    s += &symbol(on, cx - 5.0, cy - 5.0, 10.0, look.ink);
    let from = dx + DISC + 11.0;
    let room = x + w - 8.0 - from;
    let ink = match r.said.tone {
        Tone::Plain => look.ink_2,
        Tone::Now => now,
        Tone::Waits => waits,
    };
    let (name, sub) = (high(Style::Callout), high(Style::Subheadline));
    let under = on_two(r.said.words, room, size_of(Style::Subheadline));
    let top = y + (h - name - under.len() as f64 * sub) / 2.0;
    let size = size_of(Style::Callout);
    s += &sized(from, top + name / 2.0, size, 600, look.ink, &cut(&r.name, room, size), At::Start);
    for (i, words) in under.iter().enumerate() {
        s += &line(from, top + name + i as f64 * sub, Style::Subheadline, 500, ink, words, At::Start);
    }
    s
}

/// `words` whole on one line, or on two where they are too long for it.
fn on_two(words: &str, room: f64, size: f64) -> Vec<String> {
    let whole = cut(words, room, size);
    if whole == words {
        return vec![whole];
    }
    // The longest beginning that fits, and the rest.
    let first = words.match_indices(' ').map(|(i, _)| &words[..i]).filter(|s| cut(s, room, size) == **s).last();
    match first {
        Some(first) => vec![first.to_string(), cut(words[first.len()..].trim_start(), room, size)],
        None => vec![whole],
    }
}

/// `words` as they fit in `room`, an ellipsis where they end before.
fn cut(words: &str, room: f64, size: f64) -> String {
    let font = Style::Row.font();
    let wide = |s: &str| f64::from(lume_ui::text::width(s, font, size as f32));
    if wide(words) <= room {
        return words.to_string();
    }
    let mut kept: Vec<char> = words.chars().collect();
    while kept.pop().is_some() {
        let s = format!("{}…", kept.iter().collect::<String>().trim_end());
        if wide(&s) <= room {
            return s;
        }
    }
    String::new()
}

/// The dial, `across` around (`cx`, `cy`): four hours in numbers, the rest in
/// ticks, the minutes' hand in the accent; `day` in it, in a small one.
fn dial(look: &Look, d: &Shown, cx: f64, cy: f64, across: f64, day: Option<&str>) -> String {
    use std::f64::consts::PI;
    let u = across / 100.0;
    let p = |a: f64, r: f64| (n2(cx + r * u * a.sin()), n2(cy - r * u * a.cos()));
    let mut s = String::new();
    // None where a number is, nor on either side of the 12, which is wide.
    for i in (2..59).filter(|i| i % 15 != 0) {
        let a = f64::from(i) * PI / 30.0;
        let hour = i % 5 == 0;
        let ((x1, y1), (x2, y2)) = (p(a, 47.0), p(a, if hour { 41.0 } else { 44.5 }));
        let _ = write!(
            s,
            "<path d=\"M{x1} {y1}L{x2} {y2}\" {} stroke-width=\"{}\" opacity=\"{}\" stroke-linecap=\"round\"/>",
            if hour { look.ink_2 } else { look.ink_3 }.stroke(),
            n2(if hour { 2.0 } else { 1.0 } * u),
            if hour { 1.0 } else { 0.55 }
        );
    }
    let size = size_of(Style::Headline);
    for (n, x, y) in [("12", 0.0, -42.0), ("3", 42.0, 0.0), ("6", 0.0, 42.0), ("9", -42.0, 0.0)] {
        s += &sized(cx + x * u, cy + y * u, size, 600, look.ink, n, At::Middle);
    }
    if let Some(day) = day {
        s += &sized(cx, cy - 23.0 * u, size_of(Style::Footnote), 600, look.ink_2, day, At::Middle);
    }
    let hand = |a: f64, r: f64, w: f64, c: Paint| {
        let (x, y) = p(a, r);
        format!("<path d=\"M{} {}L{x} {y}\" {} stroke-width=\"{}\" stroke-linecap=\"round\"/>", n2(cx), n2(cy), c.stroke(), n2(w * u))
    };
    s += &hand((f64::from(d.hour % 12) + f64::from(d.minute) / 60.0) * PI / 6.0, 24.0, 5.0, look.ink);
    s += &hand(f64::from(d.minute) * PI / 30.0, 36.0, 3.5, look.mark);
    let _ = write!(s, "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" {}/>", n2(cx), n2(cy), n2(3.5 * u), look.ink.fill());
    s
}

/// The month, today on a plate of the accent: in (x, y, w, h).
fn days(look: &Look, initials: [&str; 7], d: &Shown, (x, y, w, h): (f64, f64, f64, f64), big: bool) -> String {
    let weeks = month_grid(d.year, d.month0);
    let row = h / (weeks.len() + 1) as f64;
    let col = w / 7.0;
    let style = if big { Style::Body } else { Style::Subheadline };
    let size = size_of(style);
    // The plate: its inset in the column, its height and its corners.
    let (inset, tall, corner) = if big { (8.0, 22.0, 9.0) } else { (1.0, 18.0, 6.0) };
    let tall = f64::min(tall, row);
    let mut s = String::new();
    let mid = |i: usize| x + col * (i as f64 + 0.5);
    for (i, n) in initials.iter().enumerate() {
        s += &sized(mid(i), y + row / 2.0, size, 600, look.ink_2, n, At::Middle);
    }
    for (r, week) in weeks.iter().enumerate() {
        let cy = y + row * (r as f64 + 1.5);
        for (i, n) in week.iter().enumerate().filter(|(_, n)| **n != 0) {
            let today = *n == d.day;
            if today {
                let _ = write!(
                    s,
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" {}/>",
                    n2(x + col * i as f64 + inset),
                    n2(cy - tall / 2.0),
                    n2(col - 2.0 * inset),
                    n2(tall),
                    n2(corner),
                    look.accent.fill()
                );
            }
            let c = if today { look.on_accent } else if i == 0 || i == 6 { look.ink_2 } else { look.ink };
            s += &sized(mid(i), cy, size, 500, c, &n.to_string(), At::Middle);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::Own;
    use resvg::usvg;

    const SIZES: [(What, f64, f64); 10] = [
        (What::Clock, 170.0, 170.0),
        (What::Clock, 360.0, 170.0),
        (What::Calendar, 170.0, 170.0),
        (What::Calendar, 360.0, 170.0),
        (What::Calendar, 360.0, 360.0),
        (What::System, 170.0, 170.0),
        (What::System, 360.0, 170.0),
        (What::Battery, 170.0, 170.0),
        (What::Battery, 360.0, 170.0),
        (What::Routines, 360.0, 170.0),
    ];

    /// The longest words there are: a Wednesday in September in Portuguese,
    /// everything full, long names.
    fn full() -> Shown {
        let cell = |device, name: &str| Cell { device, pct: 100, name: name.into() };
        Shown {
            year: 2026,
            month0: 8,
            day: 30,
            weekday: 3,
            hour: 20,
            minute: 48,
            cpu: 100,
            mem: 100,
            gpu: Some(100),
            history: vec![0, 100, 40, 100],
            history_min: 2,
            own: Some(Own { pct: 100, charging: true, full: false }),
            devices: vec![cell(Device::Mouse, "A mouse of a rather <long> name & more"), cell(Device::Mouse, "MX"), cell(Device::Other, "Pen 2"), cell(Device::Headset, "")],
            routines: {
                let raw = include_str!("../../../crates/lume-routines/tests/state-s22.json");
                let mut routines = crate::widgets::Routines::default();
                routines.state = Some(lume_routines::state::State { devices: lume_routines::state::parse("s22", raw).into_iter().collect() });
                // Out of reach but for the first one, said in its longest.
                let mut shown = routines.shown(false);
                for r in shown.iter_mut().skip(1) {
                    r.said.words = "Update Lume Routines";
                }
                shown
            },
            no_routines: false,
            events: Vec::new(),
        }
    }

    fn looks() -> Vec<Look> {
        let blue = Color::from_rgb8(0x00, 0x6E, 0xCE);
        let mut out = Vec::new();
        for (dark, tone) in [(false, 0.0), (true, 1.0)] {
            let p = Palette::new(dark, blue, 0.92);
            let glass = p.with_popup_material(Some(0.86)).popup_look(tone);
            out.extend([Look::desk(p, p), Look::desk(glass, glass), Look::preview(p.on_sheet()), Look::preview(glass.on_sheet())]);
        }
        out
    }

    /// All that a widget shows is inside its margin, but for what goes round
    /// its corner by a hair.
    #[test]
    fn every_widget_is_drawn_whole_inside_its_sheet() {
        if !crate::nevoa::on() {
            return;
        }
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        // Without SF Pro the words are in a wider face: whole, then, but nearer.
        let sf = db.faces().any(|f| f.families.iter().any(|(name, _)| name == "SF Pro Text"));
        let room = if sf { 9.0 } else { 2.0 };
        let opt = usvg::Options { fontdb: std::sync::Arc::new(db), ..Default::default() };
        let empty = Shown { own: None, devices: Vec::new(), gpu: None, history: Vec::new(), cpu: 0, mem: 0, routines: Vec::new(), no_routines: true, ..full() };
        for look in looks() {
            for (what, w, h) in SIZES {
                usvg::Tree::from_str(&card(w, h, &look), &opt).expect("a card");
                for d in [&full(), &empty] {
                    for lang in [Lang { words_pt: true, dates_pt: true }, Lang::default()] {
                        let drawn = parts(what, w, h, &look, d, lang);
                        assert!(!drawn.base.contains("NaN") && !drawn.base.contains("dasharray"), "{what:?}");
                        let tree = usvg::Tree::from_str(&drawn.base, &opt).unwrap_or_else(|e| panic!("{e}: {}", drawn.base));
                        let b = tree.root().abs_bounding_box();
                        let (lo, right, down) = (MARGIN + 9.0, MARGIN + w - room, MARGIN + h - 9.0);
                        let inside = f64::from(b.left()) >= lo && f64::from(b.top()) >= lo && f64::from(b.right()) <= right && f64::from(b.bottom()) <= down;
                        assert!(inside, "{what:?} {w}x{h} {lang:?}: {b:?}");
                        for piece in &drawn.pieces {
                            usvg::Tree::from_str(&piece.svg, &opt).expect("a piece");
                            assert!(piece.x >= PAD - 2.0 && piece.x + piece.w <= w - PAD + 2.0 && piece.y >= PAD && piece.y + piece.h <= h - PAD + 2.0, "{piece:?}");
                        }
                    }
                }
            }
        }
    }

    /// There may be none with the phone connected too: nothing is asked of him.
    #[test]
    fn with_no_routines_it_says_only_that() {
        let none = Shown { routines: Vec::new(), no_routines: true, ..full() };
        for (words_pt, says) in [(true, "Nenhuma rotina do celular ainda"), (false, "No routines from your phone yet")] {
            let drawn = parts(What::Routines, 360.0, 170.0, &looks()[0], &none, Lang { words_pt, ..Lang::default() });
            assert!(drawn.base.contains(says), "{}", drawn.base);
        }
    }

    #[test]
    fn the_words_begin_with_a_capital_and_today_is_in_the_accent() {
        if !crate::nevoa::on() {
            return;
        }
        let en = Lang::default();
        for look in looks() {
            let of = |what, w: f64, h: f64| parts(what, w, h, &look, &full(), en).base;
            assert!(of(What::System, 360.0, 170.0).contains(">System<") && of(What::Battery, 170.0, 170.0).contains(">Batteries<"));
            let month = of(What::Calendar, 360.0, 170.0);
            assert!(month.contains(">Wednesday<") && month.contains(">September<"));
            assert_eq!(month.matches(&look.accent.fill()).count(), 1, "today's plate");
            assert!(month.contains(&look.on_accent.fill()));
            assert!(of(What::Clock, 170.0, 170.0).contains(&look.mark.stroke()), "the minutes' hand");
        }
    }

    /// Of what is seen by its colour alone, on the solid sheet of each theme.
    #[test]
    fn the_bars_are_seen_on_the_sheet() {
        if !crate::nevoa::on() {
            return;
        }
        let seen = |Paint([r, g, b], _): Paint| Color::from_rgb8(r, g, b);
        for look in looks().into_iter().filter(|l| l.fill.1 == 1000) {
            for c in look.load.into_iter().chain([look.good, look.bad, look.mark]) {
                let ratio = lume_ui::palette::contrast(seen(c), seen(look.fill));
                assert!(ratio >= lume_ui::palette::SEEN, "{c:?} on {:?}: {ratio:.2}", look.fill);
            }
        }
    }

    /// What does not fit is the fullest, and never the machine's own.
    #[test]
    fn a_battery_near_its_end_is_never_left_out() {
        let cell = |device, pct| Cell { device, pct, name: String::new() };
        let all = vec![cell(Device::Laptop, 97), cell(Device::Mouse, 85), cell(Device::Keyboard, 90), cell(Device::Headset, 64), cell(Device::Pen, 6)];
        let (shown, left) = nearer_their_end(all.clone(), 4);
        assert_eq!((shown, left), (vec![all[0].clone(), all[1].clone(), all[3].clone(), all[4].clone()], 1));
        let (shown, left) = nearer_their_end(all.clone(), 3);
        assert_eq!((shown, left), (vec![all[0].clone(), all[3].clone(), all[4].clone()], 2));
        assert_eq!(nearer_their_end(all[..3].to_vec(), 3), (all[..3].to_vec(), 0));
    }

    /// One of its lines is seen on white, on black and on any gray.
    #[test]
    fn the_outline_is_seen_on_any_wallpaper() {
        if !crate::nevoa::on() {
            return;
        }
        let palette = Palette::new(false, Color::BLACK, 1.0);
        let tree = usvg::Tree::from_str(&outline(170.0, 170.0, &palette), &usvg::Options::default()).expect("the outline");
        for ground in (0..=255).step_by(5) {
            let mut on = resvg::tiny_skia::Pixmap::new(174, 174).unwrap();
            on.fill(resvg::tiny_skia::Color::from_rgba8(ground, ground, ground, 255));
            resvg::render(&tree, Default::default(), &mut on.as_mut());
            let seen = (0..8).map(|x| {
                let p = on.pixel(x, 87).unwrap();
                lume_ui::palette::contrast(Color::from_rgb8(p.red(), p.green(), p.blue()), Color::from_rgb8(ground, ground, ground))
            });
            let best = seen.fold(0.0, f64::max);
            assert!(best >= lume_ui::palette::SEEN, "on {ground}: {best:.2}");
        }
    }

    /// A tick draws again only the numbers and their bars.
    #[test]
    fn only_the_pieces_change_with_the_load() {
        if !crate::nevoa::on() {
            return;
        }
        for look in looks() {
            for (w, n) in [(170.0, 4), (360.0, 7)] {
                let at = |cpu, mem| parts(What::System, w, 170.0, &look, &Shown { cpu, mem, ..full() }, Lang::default());
                let (a, b) = (at(3, 40), at(97, 41));
                assert_eq!(a.base, b.base);
                assert_eq!((a.pieces.len(), b.pieces.len()), (n, n));
                assert_ne!(a.pieces, b.pieces);
            }
        }
    }
}
