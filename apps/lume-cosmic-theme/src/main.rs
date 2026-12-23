//! lume-cosmic-theme: gives the COSMIC apps (cosmic-files, cosmic-edit,
//! cosmic-term, cosmic-player) the lumeos look.
//!
//! Reads what the shell already decides (accent and UI font from
//! ~/.config/lumeos/settings.json, dark/light from
//! ~/.cache/lumeos/color-scheme) and writes the COSMIC config the
//! COSMIC Settings app would write: the dark and light theme builders, the
//! themes computed from them, the mode, and the toolkit options (no minimize
//! or maximize button, compact density). Never touches GTK or Qt
//! (`apply_theme_global` stays false).
//!
//!   lume-cosmic-theme           apply (skips when nothing changed)
//!   lume-cosmic-theme --force   apply even when nothing changed
//!   lume-cosmic-theme --print   show the inputs, write nothing

use cosmic_config::{Config, ConfigSet, CosmicConfigEntry};
use cosmic_theme::palette::{Srgb, Srgba};
use cosmic_theme::{CornerRadii, Density, FontConfig, FontWeight, Theme, ThemeBuilder, ThemeMode};

/// Values taken from lumeos's services/Theme.qml (design system 2026-11-27).
mod lume {
    // Surfaces, dark: _darkBg, _darkModalBg, _darkButtonBg.
    pub const DARK_BG: [f32; 3] = [0.12, 0.12, 0.13];
    pub const DARK_PRIMARY: [f32; 3] = [0.18, 0.18, 0.20];
    pub const DARK_SECONDARY: [f32; 3] = [0.22, 0.22, 0.24];
    pub const DARK_SUCCESS: &str = "6FCF97";
    pub const DARK_DANGER: &str = "FF6B6B";
    // Surfaces, light: _lightBg, white cards, _lightButtonBg.
    pub const LIGHT_BG: [f32; 3] = [0.97, 0.97, 0.97];
    pub const LIGHT_PRIMARY: [f32; 3] = [1.0, 1.0, 1.0];
    pub const LIGHT_SECONDARY: [f32; 3] = [0.91, 0.91, 0.92];
    pub const LIGHT_SUCCESS: &str = "2E7D32";
    pub const LIGHT_DANGER: &str = "D32F2F";
    // Radii: radiusCheck, small, radiusGroup, radiusDialog, capsule.
    // libcosmic's "small" radius rounds menus (the text fields' context menu
    // included), menu items and the window corners (small + 4). 11 keeps the
    // menus near radiusGroup and the window corner at 15, Hyprland's
    // decoration:rounding (2026-12-10, asked rounder menus; was radiusCtl 7).
    pub const RADII: [f32; 5] = [4.0, 11.0, 12.0, 18.0, 160.0];
    pub const UI_FONT: &str = "Adwaita Sans";
    pub const MONO_FONT: &str = "JetBrainsMono Nerd Font";
    pub const ICONS_DARK: &str = "lume-tahoe-dark";
    pub const ICONS_LIGHT: &str = "lume-tahoe-light";
}

#[derive(Debug)]
struct Inputs {
    /// On dark and on light: one, once the user picked it.
    accents: [lume_tokens::Color; 2],
    dark: bool,
    ui_font: String,
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

fn hex(s: &str) -> Option<Srgb> {
    let s = s.trim().trim_start_matches('#');
    let n = u32::from_str_radix(s.get(..6)?, 16).ok()?;
    let c = |shift: u32| ((n >> shift) & 0xff) as f32 / 255.0;
    Some(Srgb::new(c(16), c(8), c(0)))
}

fn rgba(c: [f32; 3]) -> Srgba {
    Srgba::new(c[0], c[1], c[2], 1.0)
}

/// The accent on dark and on light: the user's, or the token's.
fn accents(settings: &serde_json::Value) -> [lume_tokens::Color; 2] {
    [true, false].map(|dark| lume_tokens::accent(settings["accent"].as_str(), dark))
}

/// settings.json; an empty one when there is none. One that is there and
/// cannot be read says nothing of what was chosen: an error, and the themes
/// stay as they are.
fn read_settings() -> Result<serde_json::Value, String> {
    let path = format!("{}/.config/lumeos/settings.json", home());
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(settings @ serde_json::Value::Object(_)) => Ok(settings),
            Ok(_) => Err(format!("{path}: not an object")),
            Err(e) => Err(format!("{path}: {e}")),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Value::Null),
        Err(e) => Err(format!("{path}: {e}")),
    }
}

fn read_inputs(settings: &serde_json::Value) -> Inputs {
    let accents = accents(settings);
    // settings.json writes ui_font (uiFont was the QML property name).
    let ui_font = settings["ui_font"].as_str().or(settings["uiFont"].as_str()).filter(|s| !s.is_empty()).unwrap_or(lume::UI_FONT).to_string();
    // Authoritative color-scheme order: gsettings (driven by toggle-theme and
    // the desktop portal), then COSMIC's own Mode file, then the legacy QML
    // cache file (which goes stale when QML is not running).
    let gsettings_dark = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            if s.contains("dark") {
                Some(true)
            } else if s.contains("light") {
                Some(false)
            } else {
                None
            }
        });
    let cosmic_dark = std::fs::read_to_string(format!("{}/.config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark", home()))
        .ok()
        .and_then(|s| match s.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        });
    let cache_dark = std::fs::read_to_string(format!("{}/.cache/lumeos/color-scheme", home()))
        .ok()
        .and_then(|s| match s.trim() {
            "dark" => Some(true),
            "light" => Some(false),
            _ => None,
        });
    let dark = gsettings_dark.or(cosmic_dark).or(cache_dark).unwrap_or(true);
    Inputs { accents, dark, ui_font }
}

impl Inputs {
    fn accent(&self, dark: bool) -> lume_tokens::Color {
        self.accents[if dark { 0 } else { 1 }]
    }
}

/// The COSMIC apps look icons up with `prefer_svg` and without the output
/// scale, so the fixed-size PNG folders of lume-tahoe come out as a 32 px
/// bitmap stretched to the 1.6x screen (blurry). This writes a tiny theme,
/// lume-cosmic-<variant>, holding the SAME folder art as scalable SVGs (the
/// 256 px PNG embedded) and inheriting everything else from lume-tahoe.
/// Returns the theme name to use, or the plain lume-tahoe one when the
/// source folders are missing. Also returns the newest source mtime (stamp).
fn icon_overlay(variant: &str) -> (String, u64) {
    use base64::Engine;
    let icons = format!("{}/.local/share/icons", home());
    let src_theme = format!("lume-tahoe-{variant}");
    let src = format!("{icons}/{src_theme}/folders/256x256/places");
    let name = format!("lume-cosmic-{variant}");
    let dst = format!("{icons}/{name}");
    let Ok(entries) = std::fs::read_dir(&src) else { return (src_theme, 0) };
    let scalable = format!("{dst}/places/scalable");
    if std::fs::create_dir_all(&scalable).is_err() {
        return (src_theme, 0);
    }
    let mut newest = 0u64;
    let mut wanted = std::collections::HashSet::new();
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("png") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|x| x.to_str()).map(str::to_string) else { continue };
        let src_mtime = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok();
        if let Some(m) = src_mtime {
            newest = newest.max(m.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
        }
        let out = format!("{scalable}/{stem}.svg");
        wanted.insert(format!("{stem}.svg"));
        // Fast path: skip reading/base64-encoding the 256px PNG when the generated SVG is already up to date.
        if let (Some(sm), Ok(dm)) = (src_mtime, std::fs::metadata(&out).and_then(|m| m.modified()))
            && dm >= sm
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"256\" height=\"256\" viewBox=\"0 0 256 256\"><image width=\"256\" height=\"256\" xlink:href=\"data:image/png;base64,{b64}\"/></svg>\n"
        );
        if std::fs::read_to_string(&out).ok().as_deref() != Some(svg.as_str()) {
            let _ = std::fs::write(&out, svg);
        }
    }
    // Drop folders the source no longer has.
    if let Ok(old) = std::fs::read_dir(&scalable) {
        for e in old.flatten() {
            if !wanted.contains(e.file_name().to_string_lossy().as_ref()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let index = format!(
        "[Icon Theme]\nName={name}\nComment={src_theme} with its folder icons as scalable SVG, for the COSMIC apps (generated by lume-cosmic-theme - do not edit)\nInherits={src_theme},hicolor\nDirectories=places/scalable\n\n[places/scalable]\nSize=256\nMinSize=8\nMaxSize=1024\nContext=Places\nType=Scalable\n"
    );
    let index_path = format!("{dst}/index.theme");
    if std::fs::read_to_string(&index_path).ok().as_deref() != Some(index.as_str()) {
        let _ = std::fs::write(&index_path, index);
    }
    (name, newest)
}

fn font(family: &str, weight: FontWeight) -> FontConfig {
    let mut f = FontConfig::from(family);
    f.weight = weight;
    f
}

fn radii() -> CornerRadii {
    let [xs, s, m, l, xl] = lume::RADII;
    CornerRadii { radius_0: [0.0; 4], radius_xs: [xs; 4], radius_s: [s; 4], radius_m: [m; 4], radius_l: [l; 4], radius_xl: [xl; 4] }
}

fn builder(inp: &Inputs, dark: bool, icons_name: &str) -> ThemeBuilder {
    let (base, bg, primary, secondary, success, danger, icons) = if dark {
        (ThemeBuilder::dark(), lume::DARK_BG, lume::DARK_PRIMARY, lume::DARK_SECONDARY, lume::DARK_SUCCESS, lume::DARK_DANGER, lume::ICONS_DARK)
    } else {
        (ThemeBuilder::light(), lume::LIGHT_BG, lume::LIGHT_PRIMARY, lume::LIGHT_SECONDARY, lume::LIGHT_SUCCESS, lume::LIGHT_DANGER, lume::ICONS_LIGHT)
    };
    let accent = inp.accent(dark);
    let mut b = base
        .accent(Srgb::new(accent.r, accent.g, accent.b))
        .bg_color(rgba(bg))
        .primary_container_bg(rgba(primary))
        .success(hex(success).unwrap())
        .destructive(hex(danger).unwrap())
        .corner_radii(radii())
        // GNOME's interface weight: Regular (was Medium, heavier than GNOME).
        .font(font(&inp.ui_font, FontWeight::Normal))
        .mono_font(font(lume::MONO_FONT, FontWeight::Normal))
        .icon_theme(icons_name);
    let _ = icons;
    b.secondary_container_bg = Some(rgba(secondary));
    // libcosmic clears EVERY surface of an app (popups and menus too) with the
    // opaque bg_color while it thinks the main window is maximized, which
    // squares off the rounded menus. This only keeps that clear transparent:
    // no blur is requested (that is frosted_windows, left off) and the window
    // still paints its own opaque background.
    b.frosted_maximized_apps = true;
    b
}

/// GNOME's light text: black at 80 % (libadwaita window_fg_color,
/// rgb(0 0 6 / 80%)) instead of the near-black #191919/#292929 libcosmic
/// derives. Every dark "on" (text and icon) color of the light theme gets it;
/// the dark theme keeps its own, white as in GNOME.
fn gnome_text(theme: Theme, dark: bool) -> Theme {
    const GNOME_LIGHT_FG: &str = "#000006CC";
    if dark {
        return theme;
    }
    fn darkish(hex: &str) -> bool {
        let h = hex.trim_start_matches('#');
        let c = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("ff"), 16).unwrap_or(255) as f32 / 255.0;
        h.len() >= 6 && 0.2126 * c(0) + 0.7152 * c(2) + 0.0722 * c(4) < 0.35
    }
    fn walk(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map.iter_mut() {
                    match val {
                        serde_json::Value::String(hex) if k == "on" && darkish(hex) => {
                            *val = serde_json::Value::String(GNOME_LIGHT_FG.into());
                        }
                        _ => walk(val),
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let Ok(mut value) = serde_json::to_value(&theme) else { return theme };
    walk(&mut value);
    serde_json::from_value(value).unwrap_or(theme)
}

/// What is in the four folders of the theme, as one number: the stamp has it,
/// so that a theme another program wrote over this one is seen. The names of
/// the icons and of the pointer are not counted: Settings writes them too.
/// None when a folder cannot be read.
fn on_disk() -> Option<u64> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| std::path::Path::new(&home()).join(".config"));
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut add = |bytes: &[u8]| {
        for b in bytes.iter().chain(&[0]) {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    let folders = [
        (cosmic_theme::DARK_THEME_BUILDER_ID, ThemeBuilder::VERSION),
        (cosmic_theme::LIGHT_THEME_BUILDER_ID, ThemeBuilder::VERSION),
        (cosmic_theme::DARK_THEME_ID, Theme::VERSION),
        (cosmic_theme::LIGHT_THEME_ID, Theme::VERSION),
    ];
    for (id, version) in folders {
        let folder = base.join(format!("cosmic/{id}/v{version}"));
        let mut keys: Vec<_> = std::fs::read_dir(folder).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
        keys.sort();
        for key in keys {
            let name = key.file_name()?.to_string_lossy().into_owned();
            if name.starts_with('.') || ["icon_theme", "cursor_theme"].contains(&name.as_str()) {
                continue;
            }
            add(name.as_bytes());
            add(&std::fs::read(&key).ok()?);
        }
    }
    Some(hash)
}

/// The stamp of `inputs` with the theme that is on disk now.
fn stamp(inputs: &str) -> Option<String> {
    on_disk().map(|hash| format!("{inputs}\n{hash:016x}"))
}

fn set_bool_if_changed(cfg: &Config, key: &str, val: bool) -> Result<(), cosmic_config::Error> {
    use cosmic_config::ConfigGet;
    if cfg.get::<bool>(key).ok() == Some(val) {
        return Ok(());
    }
    cfg.set(key, val)
}

fn set_density_if_changed(cfg: &Config, key: &str, val: Density) -> Result<(), cosmic_config::Error> {
    use cosmic_config::ConfigGet;
    if cfg.get::<Density>(key).ok() == Some(val) {
        return Ok(());
    }
    cfg.set(key, val)
}

fn apply_mode_only(dark: bool) -> Result<(), String> {
    let err = |what: &str, e: cosmic_config::Error| format!("{what}: {e:?}");
    let cfg = ThemeMode::config().map_err(|e| err("mode config", e))?;
    if ThemeMode::get_entry(&cfg).ok().is_some_and(|m| m.is_dark == dark && !m.auto_switch) {
        return Ok(());
    }
    let mode = ThemeMode { is_dark: dark, auto_switch: false };
    mode.write_entry(&cfg).map_err(|e| err("write mode", e))
}

fn apply_themes(inp: &Inputs, icon_themes: &[String; 2]) -> Result<(), String> {
    let err = |what: &str, e: cosmic_config::Error| format!("{what}: {e:?}");
    for dark in [true, false] {
        let b = builder(inp, dark, &icon_themes[if dark { 0 } else { 1 }]);
        let (bcfg, tcfg) = if dark {
            (ThemeBuilder::dark_config(), Theme::dark_config())
        } else {
            (ThemeBuilder::light_config(), Theme::light_config())
        };
        let bcfg = bcfg.map_err(|e| err("builder config", e))?;
        let tcfg = tcfg.map_err(|e| err("theme config", e))?;
        b.write_entry(&bcfg).map_err(|e| err("write builder", e))?;
        gnome_text(b.build(), dark).write_entry(&tcfg).map_err(|e| err("write theme", e))?;
    }

    let tk = Config::new("com.system76.CosmicTk", 1).map_err(|e| err("toolkit config", e))?;
    set_bool_if_changed(&tk, "apply_theme_global", false).map_err(|e| err("apply_theme_global", e))?;
    set_bool_if_changed(&tk, "show_minimize", false).map_err(|e| err("show_minimize", e))?;
    set_bool_if_changed(&tk, "show_maximize", false).map_err(|e| err("show_maximize", e))?;
    set_density_if_changed(&tk, "header_size", Density::Compact).map_err(|e| err("header_size", e))?;
    set_density_if_changed(&tk, "interface_density", Density::Compact).map_err(|e| err("interface_density", e))?;
    Ok(())
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_default();
    let inp = match read_settings() {
        Ok(settings) => read_inputs(&settings),
        Err(e) => {
            eprintln!("lume-cosmic-theme: {e}: nothing changed");
            std::process::exit(1);
        }
    };
    if arg == "--print" {
        println!("accent {}  dark {}  font {:?}", inp.accent(inp.dark).hex(), inp.dark, inp.ui_font);
        return;
    }
    // For lume-accent-sync, which cannot read the tokens.
    if arg == "--accent" {
        println!("{}", inp.accent(inp.dark).hex());
        return;
    }
    // Keep `inp.dark` OUT of the theme-builder stamp so toggling Light <-> Dark
    // never rewrites all ~145 Dark/Light RON files (avoiding an uncoalesced
    // libcosmic inotify + wgpu redraw storm across every open app).
    let stamp_path = format!("{}/.cache/lumeos/cosmic-theme.stamp", home());
    let (dark_icons, dark_mtime) = icon_overlay("dark");
    let (light_icons, light_mtime) = icon_overlay("light");
    let theme_stamp = format!("v7 {} {} {} {dark_mtime} {light_mtime}", inp.accent(true).hex(), inp.accent(false).hex(), inp.ui_font);
    // The stamp says what was written last, by this program; the disk, whether
    // it is still there.
    let written = std::fs::read_to_string(&stamp_path).ok();
    let need_themes = arg == "--force" || written.is_none() || written != stamp(&theme_stamp);

    if need_themes {
        if let Err(e) = apply_themes(&inp, &[dark_icons, light_icons]) {
            eprintln!("lume-cosmic-theme: {e}");
            std::process::exit(1);
        }
        if let Some(dir) = std::path::Path::new(&stamp_path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Without one, it is written again next time.
        let _ = match stamp(&theme_stamp) {
            Some(stamp) => std::fs::write(&stamp_path, stamp),
            None => std::fs::remove_file(&stamp_path),
        };
    }
    if let Err(e) = apply_mode_only(inp.dark) {
        eprintln!("lume-cosmic-theme: {e}");
        std::process::exit(1);
    }
    if need_themes {
        println!("COSMIC theme applied: accent {}, {}, {}", inp.accent(inp.dark).hex(), if inp.dark { "dark" } else { "light" }, inp.ui_font);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_choice_the_accent_is_the_token_s() {
        let token = [true, false].map(|dark| lume_tokens::accent(None, dark));
        for none in [serde_json::Value::Null, serde_json::json!({}), serde_json::json!({"accent": ""})] {
            assert_eq!(accents(&none), token);
        }
        assert_eq!(accents(&serde_json::json!({"accent": "#006ECE"})).map(|c| c.hex()), ["#006ECE", "#006ECE"]);
    }
}
