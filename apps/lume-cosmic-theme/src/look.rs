//! The colours and the measures the other toolkits take, out of the tokens:
//! each has a name, and the templates (`gtk4.css`, `gtk3.css`, Kvantum's
//! table) know nothing else.

use lume_tokens::{Color, Ground, Ink, Pair, Paint, Set};

pub struct Look {
    pub dark: bool,
    /// Whether the accent is LumeOS's own, drawn to be read as text too.
    pub own_accent: bool,
    colors: Vec<(&'static str, Color)>,
}

impl Look {
    pub fn new(set: &Set, dark: bool, accent: Color) -> Look {
        let p = &set.palette;
        let c = &p.control;
        let paint = |v: Pair<Paint>| paint(set, dark, accent, v);
        let own_accent = accent == paint(p.accent);
        // No glass here (these windows are the toolkits', and only the
        // compositor may blur): a card lies on a solid page.
        let page = paint(p.window.page);
        let on_accent = on_accent(set, accent, paint(c.on_accent));
        // As `lume_ui::palette::away_from`.
        let shade = |strength: f32, drawn: Pair<Paint>| {
            let [black, white] = [0.0, 1.0].map(|v| Color::new(v, v, v, 1.0));
            let end = if contrast(on_accent, black) >= contrast(on_accent, white) { black } else { white };
            if strength > 0.0 { mix(paint(drawn), end, strength) } else { paint(drawn) }
        };
        let mut colors = vec![
            ("page", page),
            ("card", atop(paint(p.sheet.card_solid), page)),
            ("ink", paint(p.fg)),
            ("ink-2", paint(p.fg_subtle)),
            ("ink-3", paint(c.ink_3)),
            ("line", paint(c.line)),
            ("accent", accent),
            ("accent-text", to_read(accent, page, dark)),
            ("accent-top", paint(if own_accent { c.own_top } else { c.accent_top })),
            ("accent-hover", if own_accent { paint(c.own_hover) } else { shade(set.control.accent_lit, c.accent_hover) }),
            ("accent-pressed", shade(set.control.accent_held, c.accent_pressed)),
            ("on-accent", on_accent),
            ("chosen", paint(c.chosen)),
            ("chosen-line", paint(c.chosen_line)),
            ("top", paint(c.top)),
            ("base", paint(c.base)),
            ("hover", paint(c.hover)),
            ("pressed", paint(c.pressed)),
            ("fill", paint(c.fill)),
            ("fill-2", paint(c.fill_2)),
            ("knob-top", paint(c.knob_top)),
            ("knob-base", paint(c.knob_base)),
            ("shadow", paint(c.shadow)),
            ("contact", paint(c.contact)),
            ("sheet", paint(p.sheet.solid)),
            ("sheet-line", atop(paint(p.sheet.line), paint(p.sheet.solid))),
            ("sheet-shadow", paint(p.sheet.shadow)),
            ("sheet-contact", paint(p.sheet.contact)),
            ("danger", paint(p.danger)),
            ("danger-solid", paint(c.danger_solid)),
            ("danger-hover", paint(c.danger_hover)),
            ("danger-pressed", paint(c.danger_pressed)),
            ("on-danger", paint(c.on_danger_solid)),
            ("success", paint(p.success)),
            ("warn", paint(p.warn)),
            ("success-soft", paint(c.success_soft)),
            ("window-pressed", paint(p.window.pressed)),
            ("close-hover", paint(p.window.close_hover)),
            ("close-pressed", paint(p.window.close_pressed)),
            ("on-close", paint(p.window.on_close)),
        ];
        // The same without an alpha, over the page: for what is drawn over
        // something of the toolkit's, and for Qt's palette.
        for (solid, of) in [
            ("solid-top", "top"),
            ("solid-base", "base"),
            ("solid-hover", "hover"),
            ("solid-pressed", "pressed"),
            ("solid-fill", "fill"),
            ("solid-fill-2", "fill-2"),
            ("solid-chosen", "chosen"),
            ("solid-line", "line"),
        ] {
            let of = colors.iter().find(|(n, _)| *n == of).unwrap().1;
            colors.push((solid, atop(of, page)));
        }
        Look { dark, own_accent, colors }
    }

    pub fn colors(&self) -> &[(&'static str, Color)] {
        &self.colors
    }

    pub fn color(&self, name: &str) -> Option<Color> {
        self.colors.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
    }
}

/// The measures, px.
pub fn sizes(set: &Set) -> Vec<(&'static str, f32)> {
    let c = &set.control;
    vec![
        ("control.height", c.height),
        ("control.height-small", c.height_small),
        ("control.height-tiny", c.height_tiny),
        ("control.pad-x", c.pad_x),
        ("control.pad-x-small", c.pad_x_small),
        ("control.radius", c.radius),
        ("control.radius-small", c.radius_small),
        ("control.radius-tiny", c.radius_tiny),
        ("control.shadow-y", c.shadow_y),
        ("control.shadow-blur", c.shadow_blur),
        ("control.contact-y", c.contact_y),
        ("control.contact-blur", c.contact_blur),
        ("control.focus-w", c.focus_w),
        ("control.focus-gap", c.focus_gap),
        ("control.disabled", c.disabled),
        ("field.height", set.field.height),
        ("field.radius", set.field.radius),
        ("field.pad-x", set.field.pad_x),
        ("field.edge-w", set.field.edge_w),
        ("field.focus-w", set.field.focus_w),
        ("switch.w", set.switch.size.0),
        ("switch.h", set.switch.size.1),
        ("switch.knob", set.switch.knob.0),
        ("switch.knob-off", set.switch.knob_off.0),
        ("switch.edge-w", set.switch.edge_w),
        ("slider.track", set.slider.tahoe_track_h),
        ("slider.knob", set.slider.tahoe_knob.0),
        ("segmented.height", set.segmented.height),
        ("segmented.radius", set.segmented.radius),
        ("segmented.thumb-radius", set.segmented.thumb_radius),
        ("segmented.inset", set.segmented.inset),
        ("window.bar-h", set.window.bar_h_cosmic),
        ("window.disc", set.window.disc_cosmic),
        ("window.page-radius", set.window.page_radius),
        ("tab.height", set.tab.height),
        ("tab.radius", set.tab.radius),
        ("menu.row-h", set.menu.row_h),
        ("menu.pad", set.menu.card_pad),
        ("menu.radius", set.menu.card_radius),
        ("menu.row-radius", set.menu.highlight_radius),
        ("card.radius", set.sheet.card_radius),
        ("group.radius", set.group.radius),
        ("sheet.radius", set.sheet.radius),
        ("sheet.shadow-y", set.sheet.shadow_y),
        ("sheet.shadow-blur", set.sheet.shadow_blur),
        ("sheet.contact-y", set.sheet.contact_y),
        ("sheet.contact-blur", set.sheet.contact_blur),
        ("sheet.line-w", set.sheet.line_w),
        ("side.radius", set.side.radius),
        ("scrollbar.width", set.scrollbar.width),
    ]
}

/// `lume_ui::palette::Palette::of`, opaque: this program has no lume-ui
/// (which would bring all of libcosmic). The tests hold the two together.
fn paint(set: &Set, dark: bool, accent: Color, v: Pair<Paint>) -> Color {
    match v.get(dark) {
        Paint::Color { opaque, .. } => opaque,
        Paint::Over { ground, ink, amount, alpha } => {
            let ground = match ground {
                Ground::Panel => paint(set, dark, accent, set.palette.panel),
                Ground::Pill => paint(set, dark, accent, set.palette.pill),
                Ground::Card => paint(set, dark, accent, set.palette.card.bg),
                Ground::Accent => accent,
                Ground::White => ground.fixed().expect("white is a colour of its own"),
            };
            let ink = match ink {
                Ink::Color(c) => c,
                Ink::Accent => accent,
            };
            Color { a: alpha.unwrap_or(1.0), ..mix(ground, ink, amount) }
        }
        Paint::Accent { scale, alpha } => {
            let part = |v: f32| (v * scale).min(1.0);
            Color::new(part(accent.r), part(accent.g), part(accent.b), alpha.unwrap_or(accent.a))
        }
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let part = |a: f32, b: f32| a + (b - a) * t;
    Color::new(part(a.r, b.r), part(a.g, b.g), part(a.b, b.b), a.a)
}

/// `top` over an opaque `ground`.
pub fn atop(top: Color, ground: Color) -> Color {
    Color { a: 1.0, ..mix(ground, top, top.a) }
}

/// WCAG's contrast.
pub fn contrast(a: Color, b: Color) -> f64 {
    let y = |c: Color| {
        let part = |v: f32| {
            let v = f64::from(v);
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
    };
    let (a, b) = (y(a), y(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color` as text on `ground`: as it is where it reads, else as little
/// lighter (on dark; darker, on light) as makes it.
fn to_read(color: Color, ground: Color, dark: bool) -> Color {
    let end = if dark { 1.0 } else { 0.0 };
    let end = Color::new(end, end, end, color.a);
    // Over the 4.5 asked for, by what 8 bits may round off.
    (0..=100).map(|step| mix(color, end, step as f32 / 100.0)).find(|c| contrast(*c, ground) >= 4.55).unwrap_or(end)
}

/// What is written on the accent, as lume-ui's `written_on`: the token while
/// it reads there, else white or the light theme's ink.
fn on_accent(set: &Set, accent: Color, token: Color) -> Color {
    if contrast(token, accent) >= 4.5 {
        return token;
    }
    let white = paint(set, false, accent, set.palette.fg_on_accent);
    let ink = paint(set, false, accent, set.palette.fg);
    if contrast(white, accent) < 2.5 && contrast(ink, accent) > contrast(white, accent) { ink } else { white }
}
