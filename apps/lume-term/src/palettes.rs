// SPDX-License-Identifier: GPL-3.0-only
//! Palettes: lume's (GNOME's Adwaita), COSMIC Terminal's own, the 244 Ptyxis ships (from the Gogh
//! collection, MIT; bundled in palettes/gogh-ptyxis.palette, Ptyxis'
//! key-file format), and the ones made in the preferences, kept in
//! com.system76.CosmicTerm (color_schemes_dark / color_schemes_light) so
//! COSMIC Terminal sees them too.

use std::collections::HashMap;

use alacritty_terminal::term::color::Colors;
use cosmic_term::config::{ColorScheme, ColorSchemeAnsi, ColorSchemeId, ColorSchemeKind, Config};
use cosmic_term::terminal_theme;
use hex_color::HexColor;

const BUNDLED: &str = include_str!("../palettes/gogh-ptyxis.palette");

/// Where a palette comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Cosmic,
    /// Ptyxis' main ones (Primary=true), listed first.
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

/// lume's palettes, the default ones: GNOME's Adwaita, as in the kitty
/// themes toggle-theme switches (~/.config/kitty/themes/adwaita-*.conf).
pub const LUME_DARK: &str = "lume Dark";
pub const LUME_LIGHT: &str = "lume Light";

fn lume() -> [Palette; 2] {
    let hex = |s: &str| HexColor::parse(s).ok();
    // Adwaita's ANSI colors, the same in both.
    let normal = ColorSchemeAnsi {
        black: hex("#241F31"),
        red: hex("#C01C28"),
        green: hex("#2EC27E"),
        yellow: hex("#F5C211"),
        blue: hex("#1E78E4"),
        magenta: hex("#9841BB"),
        cyan: hex("#0AB9DC"),
        white: hex("#C0BFBC"),
    };
    let bright = ColorSchemeAnsi {
        black: hex("#5E5C64"),
        red: hex("#ED333B"),
        green: hex("#57E389"),
        yellow: hex("#F8E45C"),
        blue: hex("#51A1FF"),
        magenta: hex("#C061CB"),
        cyan: hex("#4FD2FD"),
        white: hex("#F6F5F4"),
    };
    let palette = |name: &str, kind, background, foreground| Palette {
        name: name.to_string(),
        kind,
        origin: Origin::Primary,
        scheme: ColorScheme {
            name: name.to_string(),
            foreground: hex(foreground),
            background: hex(background),
            cursor: hex(foreground),
            normal: normal.clone(),
            bright: bright.clone(),
            ..Default::default()
        },
    };
    [
        palette(LUME_LIGHT, ColorSchemeKind::Light, "#FFFFFF", "#000000"),
        palette(LUME_DARK, ColorSchemeKind::Dark, "#1D1D20", "#FFFFFF"),
    ]
}

/// Every palette, both kinds: lume's, COSMIC's, then Ptyxis', then the
/// custom ones (a custom one replaces a bundled one of the same name).
pub fn all(config: &Config) -> Vec<Palette> {
    let mut out = Vec::from(lume());
    for ((name, kind), colors) in terminal_theme::terminal_themes() {
        out.push(Palette {
            scheme: ColorScheme::from((name.as_str(), &colors)),
            name,
            kind,
            origin: Origin::Cosmic,
        });
    }
    static BUNDLED_PARSED: std::sync::OnceLock<Vec<Palette>> = std::sync::OnceLock::new();
    out.extend(BUNDLED_PARSED.get_or_init(|| parse(BUNDLED)).iter().cloned());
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
}
