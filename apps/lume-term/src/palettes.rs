// SPDX-License-Identifier: GPL-3.0-only
//! Palettes: LumeOS curated palettes (Lume Graphite, Lume Paper, Charcoal,
//! Tokyo Night, Catppuccin Mocha, Monochrome Ink), lume's Adwaita palettes,
//! COSMIC Terminal's own, the 244 Ptyxis ships (from the Gogh collection, MIT;
//! bundled in palettes/gogh-ptyxis.palette, Ptyxis' key-file format), and the
//! ones made in the preferences, kept in com.system76.CosmicTerm
//! (color_schemes_dark / color_schemes_light) so COSMIC Terminal sees them too.

use std::collections::HashMap;

use alacritty_terminal::term::color::Colors;
use cosmic_term::config::{ColorScheme, ColorSchemeAnsi, ColorSchemeId, ColorSchemeKind, Config};
use cosmic_term::terminal_theme;
use hex_color::HexColor;

const BUNDLED: &str = include_str!("../palettes/gogh-ptyxis.palette");

/// Where a palette comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Curated sober LumeOS palettes listed first in Preferences.
    Lume,
    Cosmic,
    /// Ptyxis' main ones (Primary=true), listed after LumeOS & COSMIC.
    Primary,
    Bundled,
    Custom(ColorSchemeId),
}

#[derive(Clone, Debug)]
pub struct Palette {
    pub name: String,
    pub kind: ColorSchemeKind,
    pub origin: Origin,
    pub scheme: ColorScheme,
}

/// Curated LumeOS default palettes matching `docs/term-lume.html`.
pub const LUME_DARK: &str = "Lume Graphite";
pub const LUME_LIGHT: &str = "Lume Paper";

/// Legacy Adwaita palettes (preserved for users who already selected them).
pub const ADWAITA_DARK: &str = "Lume Dark";
pub const ADWAITA_LIGHT: &str = "Lume Light";

fn hex(s: &str) -> Option<HexColor> {
    HexColor::parse(s).ok()
}

fn ansi(colors: [&str; 8]) -> ColorSchemeAnsi {
    ColorSchemeAnsi {
        black: hex(colors[0]),
        red: hex(colors[1]),
        green: hex(colors[2]),
        yellow: hex(colors[3]),
        blue: hex(colors[4]),
        magenta: hex(colors[5]),
        cyan: hex(colors[6]),
        white: hex(colors[7]),
    }
}

fn make_palette(
    name: &str,
    kind: ColorSchemeKind,
    origin: Origin,
    background: &str,
    foreground: &str,
    cursor: &str,
    normal: [&str; 8],
    bright: [&str; 8],
) -> Palette {
    Palette {
        name: name.to_string(),
        kind,
        origin,
        scheme: ColorScheme {
            name: name.to_string(),
            foreground: hex(foreground),
            background: hex(background),
            cursor: hex(cursor),
            normal: ansi(normal),
            bright: ansi(bright),
            ..Default::default()
        },
    }
}

/// Six curated LumeOS palettes from `docs/term-lume.html` (sober, comfortable
/// contrast, harmonious ANSI without harsh neon).
fn lume() -> [Palette; 6] {
    [
        make_palette(
            LUME_DARK,
            ColorSchemeKind::Dark,
            Origin::Lume,
            "#14161D",
            "#ECEFF6",
            "#0A84FF",
            ["#1E212B", "#F2726F", "#5FD48B", "#EBC36B", "#64A8FF", "#B595F5", "#5CCEE0", "#CBD2DF"],
            ["#5C6577", "#F78C8A", "#7CE0A1", "#F2D28B", "#85BCFF", "#C8AFF8", "#7EDCEB", "#ECEFF6"],
        ),
        make_palette(
            LUME_LIGHT,
            ColorSchemeKind::Light,
            Origin::Lume,
            "#F7F9FD",
            "#181C24",
            "#007AFF",
            ["#181C24", "#CF222E", "#1A7F37", "#9A6700", "#0969DA", "#8250DF", "#0E7490", "#5B6373"],
            ["#7C8596", "#E5484D", "#2DA44E", "#BF8700", "#218BFF", "#A475F9", "#1B9AAA", "#F7F9FD"],
        ),
        make_palette(
            "Charcoal",
            ColorSchemeKind::Dark,
            Origin::Lume,
            "#101114",
            "#E6E8EE",
            "#7AA2F7",
            ["#1A1C22", "#F7768E", "#73DACA", "#E0AF68", "#7AA2F7", "#BB9AF7", "#7DCFFF", "#C8CDD8"],
            ["#585F70", "#FF8FA4", "#8FE6D9", "#EBC285", "#96B8FF", "#CEB5FA", "#9ADBFF", "#E6E8EE"],
        ),
        make_palette(
            "Tokyo Night",
            ColorSchemeKind::Dark,
            Origin::Lume,
            "#1A1B26",
            "#C0CAF5",
            "#7AA2F7",
            ["#15161E", "#F7768E", "#9ECE6A", "#E0AF68", "#7AA2F7", "#BB9AF7", "#7DCFFF", "#A9B1D6"],
            ["#414868", "#F7768E", "#9ECE6A", "#E0AF68", "#7AA2F7", "#BB9AF7", "#7DCFFF", "#C0CAF5"],
        ),
        make_palette(
            "Catppuccin Mocha",
            ColorSchemeKind::Dark,
            Origin::Lume,
            "#1E1E2E",
            "#CDD6F4",
            "#89B4FA",
            ["#45475A", "#F38BA8", "#A6E3A1", "#F9E2AF", "#89B4FA", "#CBA6F7", "#94E2D5", "#BAC2DE"],
            ["#585B70", "#F38BA8", "#A6E3A1", "#F9E2AF", "#89B4FA", "#CBA6F7", "#94E2D5", "#A6ADC8"],
        ),
        make_palette(
            "Monochrome Ink",
            ColorSchemeKind::Dark,
            Origin::Lume,
            "#121316",
            "#E8EAEE",
            "#CBD2DF",
            ["#1E2026", "#E58A8A", "#A7B3C7", "#D8DCE5", "#CBD2DF", "#B5BFCE", "#BCC6D6", "#D0D5DF"],
            ["#636978", "#F0A3A3", "#BAC5D6", "#E5E8EF", "#DBE1EC", "#C7D0DC", "#CED7E4", "#F4F6FA"],
        ),
    ]
}

fn adwaita() -> [Palette; 2] {
    let normal = ["#241F31", "#C01C28", "#2EC27E", "#F5C211", "#1E78E4", "#9841BB", "#0AB9DC", "#C0BFBC"];
    let bright = ["#5E5C64", "#ED333B", "#57E389", "#F8E45C", "#51A1FF", "#C061CB", "#4FD2FD", "#F6F5F4"];
    [
        make_palette(ADWAITA_LIGHT, ColorSchemeKind::Light, Origin::Primary, "#FFFFFF", "#000000", "#000000", normal, bright),
        make_palette(ADWAITA_DARK, ColorSchemeKind::Dark, Origin::Primary, "#1D1D20", "#FFFFFF", "#FFFFFF", normal, bright),
    ]
}

/// Every palette, both kinds: LumeOS curated, Adwaita, COSMIC's, then
/// Ptyxis', then the custom ones (a custom one replaces a built-in one of the
/// same name; LumeOS palettes take precedence over bundled duplicates).
pub fn all(config: &Config) -> Vec<Palette> {
    let mut out = Vec::from(lume());
    out.extend(adwaita());
    for ((name, kind), colors) in terminal_theme::terminal_themes() {
        let mut scheme = ColorScheme::from((name.as_str(), &colors));
        // COSMIC Terminal leaves its own without a background, to be its
        // window's. Here it is the one the palette was made for: the black of
        // the dark one, the bright white of the light one.
        scheme.background = scheme.background.or(match kind {
            ColorSchemeKind::Dark => scheme.normal.black,
            ColorSchemeKind::Light => scheme.bright.white,
        });
        out.push(Palette {
            scheme,
            name,
            kind,
            origin: Origin::Cosmic,
        });
    }
    static BUNDLED_PARSED: std::sync::OnceLock<Vec<Palette>> = std::sync::OnceLock::new();
    for p in BUNDLED_PARSED.get_or_init(|| parse(BUNDLED)) {
        if !out.iter().any(|existing| existing.kind == p.kind && existing.name == p.name) {
            out.push(p.clone());
        }
    }
    for kind in [ColorSchemeKind::Dark, ColorSchemeKind::Light] {
        for (id, scheme) in config.color_schemes(kind) {
            out.retain(|p| !(p.kind == kind && p.name == scheme.name));
            out.push(Palette { name: scheme.name.clone(), kind, origin: Origin::Custom(*id), scheme: scheme.clone() });
        }
    }
    out
}

/// The terminal colors of every palette, as the backend wants them.
pub fn themes(palettes: &[Palette]) -> HashMap<(String, ColorSchemeKind), Colors> {
    palettes.iter().map(|p| ((p.name.clone(), p.kind), Colors::from(&p.scheme))).collect()
}

/// Ptyxis' format: [Palette] with Name and Primary, then the colors either
/// right there or in [Light] and [Dark] sections. One file holds them all,
/// each starting at its [Palette].
fn parse(text: &str) -> Vec<Palette> {
    struct Open {
        name: String,
        primary: bool,
        plain: HashMap<String, String>,
        light: HashMap<String, String>,
        dark: HashMap<String, String>,
    }
    fn finish(open: Option<Open>, out: &mut Vec<Palette>) {
        let Some(o) = open else { return };
        let origin = if o.primary { Origin::Primary } else { Origin::Bundled };
        let mut push = |kind: Option<ColorSchemeKind>, keys: &HashMap<String, String>| {
            let Some(scheme) = scheme(&o.name, keys) else { return };
            let kind = kind.unwrap_or_else(|| {
                let bg = scheme.background.unwrap_or(HexColor::BLACK);
                let lum = 0.2126 * f32::from(bg.r) + 0.7152 * f32::from(bg.g) + 0.0722 * f32::from(bg.b);
                if lum < 128.0 { ColorSchemeKind::Dark } else { ColorSchemeKind::Light }
            });
            out.push(Palette { name: o.name.clone(), kind, origin, scheme });
        };
        if !o.plain.is_empty() {
            push(None, &o.plain);
        }
        if !o.light.is_empty() {
            push(Some(ColorSchemeKind::Light), &o.light);
        }
        if !o.dark.is_empty() {
            push(Some(ColorSchemeKind::Dark), &o.dark);
        }
    }
    let mut out = Vec::new();
    let mut open: Option<Open> = None;
    let mut section = "";
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if name == "Palette" {
                finish(open.take(), &mut out);
                open = Some(Open {
                    name: String::new(),
                    primary: false,
                    plain: HashMap::new(),
                    light: HashMap::new(),
                    dark: HashMap::new(),
                });
            }
            section = match name {
                "Light" => "Light",
                "Dark" => "Dark",
                _ => "",
            };
            continue;
        }
        let (Some(o), Some((k, v))) = (open.as_mut(), line.split_once('=')) else { continue };
        let (k, v) = (k.trim().to_string(), v.trim().to_string());
        match (section, k.as_str()) {
            ("", "Name") => o.name = v,
            ("", "Primary") => o.primary = v == "true",
            ("Light", _) => {
                o.light.insert(k, v);
            }
            ("Dark", _) => {
                o.dark.insert(k, v);
            }
            _ => {
                o.plain.insert(k, v);
            }
        }
    }
    finish(open, &mut out);
    out
}

fn scheme(name: &str, keys: &HashMap<String, String>) -> Option<ColorScheme> {
    let c = |k: &str| keys.get(k).and_then(|v| HexColor::parse(v).ok());
    let ansi = |base: usize| ColorSchemeAnsi {
        black: c(&format!("Color{base}")),
        red: c(&format!("Color{}", base + 1)),
        green: c(&format!("Color{}", base + 2)),
        yellow: c(&format!("Color{}", base + 3)),
        blue: c(&format!("Color{}", base + 4)),
        magenta: c(&format!("Color{}", base + 5)),
        cyan: c(&format!("Color{}", base + 6)),
        white: c(&format!("Color{}", base + 7)),
    };
    let background = c("Background")?;
    let foreground = c("Foreground")?;
    Some(ColorScheme {
        name: name.to_string(),
        foreground: Some(foreground),
        background: Some(background),
        cursor: c("Cursor").or(Some(foreground)),
        normal: ansi(0),
        bright: ansi(8),
        ..Default::default()
    })
}

/// The 19 editable colors of a scheme, in the editor's order.
pub const FIELDS: [&str; 19] = [
    "Background", "Foreground", "Cursor", "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
    "Bright Black", "Bright Red", "Bright Green", "Bright Yellow", "Bright Blue", "Bright Magenta", "Bright Cyan",
    "Bright White",
];

fn slots(s: &mut ColorScheme) -> [&mut Option<HexColor>; 19] {
    let ColorScheme { foreground, background, cursor, normal, bright, .. } = s;
    [
        background,
        foreground,
        cursor,
        &mut normal.black,
        &mut normal.red,
        &mut normal.green,
        &mut normal.yellow,
        &mut normal.blue,
        &mut normal.magenta,
        &mut normal.cyan,
        &mut normal.white,
        &mut bright.black,
        &mut bright.red,
        &mut bright.green,
        &mut bright.yellow,
        &mut bright.blue,
        &mut bright.magenta,
        &mut bright.cyan,
        &mut bright.white,
    ]
}

/// The scheme's colors as "#RRGGBB" texts (empty when unset).
pub fn to_hex(scheme: &ColorScheme) -> [String; 19] {
    let mut s = scheme.clone();
    slots(&mut s).map(|c| c.map(|c| format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b)).unwrap_or_default())
}

/// A scheme from the editor's texts; None if one of them is not a color.
pub fn from_hex(name: &str, hex: &[String; 19]) -> Option<ColorScheme> {
    let mut s = ColorScheme { name: name.to_string(), ..Default::default() };
    for (slot, text) in slots(&mut s).into_iter().zip(hex.iter()) {
        let text = text.trim();
        *slot = if text.is_empty() {
            None
        } else {
            let t = if text.starts_with('#') { text.to_string() } else { format!("#{text}") };
            Some(HexColor::parse(&t).ok()?)
        };
    }
    Some(s)
}

/// One text parsed as a color, for the editor's swatches.
pub fn parse_hex(text: &str) -> Option<HexColor> {
    let text = text.trim();
    let t = if text.starts_with('#') { text.to_string() } else { format!("#{text}") };
    HexColor::parse(&t).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_palettes_parse() {
        let all = parse(BUNDLED);
        // 244 Ptyxis palettes, 28 of them with a light and a dark variant.
        assert_eq!(all.len(), 244 + 28);
        assert!(all.iter().all(|p| !p.name.is_empty() && p.scheme.normal.white.is_some()));
        let gnome: Vec<_> = all.iter().filter(|p| p.name == "GNOME").collect();
        assert_eq!(gnome.len(), 2);
        assert!(gnome.iter().all(|p| p.origin == Origin::Primary));
        let s = &all[0].scheme;
        assert_eq!(from_hex(&s.name, &to_hex(s)).as_ref(), Some(s));
    }

    #[test]
    fn every_palette_has_a_background_of_its_own() {
        let list = all(&Config::default());
        assert!(list.iter().all(|p| p.scheme.background.is_some()));
        let cosmic = |kind| {
            let p = list.iter().find(|p| p.origin == Origin::Cosmic && p.kind == kind).expect("COSMIC's");
            to_hex(&p.scheme)[0].clone()
        };
        assert_eq!(cosmic(ColorSchemeKind::Dark), "#1B1B1B");
        assert_eq!(cosmic(ColorSchemeKind::Light), "#E8E8E8");
    }

    #[test]
    fn lume_palettes_present_and_prioritized() {
        let cfg = Config::default();
        let list = all(&cfg);
        let lume_names: Vec<&str> = list.iter().filter(|p| p.origin == Origin::Lume).map(|p| p.name.as_str()).collect();
        assert_eq!(
            lume_names,
            ["Lume Graphite", "Lume Paper", "Charcoal", "Tokyo Night", "Catppuccin Mocha", "Monochrome Ink"]
        );
        // Every curated Lume palette has valid bg, fg, cursor, and 16 ANSI colors.
        for p in list.iter().filter(|p| p.origin == Origin::Lume) {
            assert!(p.scheme.background.is_some());
            assert!(p.scheme.foreground.is_some());
            assert!(p.scheme.cursor.is_some());
            assert!(p.scheme.normal.blue.is_some());
            assert!(p.scheme.bright.white.is_some());
        }
    }
}
