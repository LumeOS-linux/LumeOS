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
//!   lume-cosmic-theme --accent  the accent, for lume-accent-sync
//!   lume-cosmic-theme --files   GTK's and Qt's files in this look: a name and
//!                               a path in HOME by line (none in `hoje`)
//!   lume-cosmic-theme --file N  the text of one of them; nothing is written

use std::path::{Path, PathBuf};

use cosmic_config::{Config, ConfigSet, CosmicConfigEntry};
use cosmic_theme::palette::{Srgb, Srgba};
use cosmic_theme::{CornerRadii, Density, FontConfig, FontWeight, Theme, ThemeBuilder, ThemeMode};

mod files;
mod kvantum;
mod look;

/// Values taken from lumeos's services/Theme.qml (design system 2026-11-27).
mod lume {
    // Surfaces, dark: _darkBg, _darkModalBg, _darkButtonBg.
    pub const DARK_BG: [f32; 3] = [0.12, 0.12, 0.13];
    pub const DARK_PRIMARY: [f32; 3] = [0.18, 0.18, 0.20];
    pub const DARK_SECONDARY: [f32; 3] = [0.22, 0.22, 0.24];
    pub const DARK_SUCCESS: &str = "6FCF97";
    pub const DARK_DANGER: &str = "FF6B6B";
    // Surfaces, light: white, by its owner's word (2026-12-23), and so are the
    // cards; _lightButtonBg.
    pub const LIGHT_BG: [f32; 3] = [1.0, 1.0, 1.0];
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

/// Whether an icon theme of this name is installed.
fn has_icons(name: &str) -> bool {
    let data = std::env::var("XDG_DATA_HOME").ok().filter(|d| d.starts_with('/')).unwrap_or_else(|| format!("{}/.local/share", home()));
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut roots = vec![PathBuf::from(home()).join(".icons"), Path::new(&data).join("icons")];
    // Where this program writes its own, whatever the variables say.
    roots.push(PathBuf::from(home()).join(".local/share/icons"));
    roots.extend(dirs.split(':').map(|d| Path::new(d).join("icons")));
    !name.is_empty() && roots.iter().any(|r| r.join(name).join("index.theme").is_file())
}

/// `ours` when it is installed. When it is not, the icons in use stay, for no
/// app to be sent to a theme that is not there; without any, libcosmic's own.
fn icons_or_kept(ours: String, dark: bool) -> String {
    use cosmic_config::ConfigGet;
    if has_icons(&ours) {
        return ours;
    }
    let config = if dark { Theme::dark_config() } else { Theme::light_config() };
    let kept = config.ok().and_then(|c| c.get::<String>("icon_theme").ok()).filter(|n| !n.is_empty());
    let kept = kept.unwrap_or_else(|| if dark { ThemeBuilder::dark() } else { ThemeBuilder::light() }.icon_theme);
    eprintln!("lume-cosmic-theme: no icon theme is called {ours}: {kept} stays");
    kept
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

/// The same radii, of the tokens. libcosmic has one for menus, their items and
/// what is typed in (`s`, and the window's own corner, 4 more): the control's.
fn token_radii(set: &lume_tokens::Set) -> CornerRadii {
    let c = &set.control;
    CornerRadii {
        radius_0: [0.0; 4],
        radius_xs: [lume::RADII[0]; 4],
        radius_s: [c.radius; 4],
        radius_m: [set.sheet.card_radius; 4],
        radius_l: [set.sheet.radius; 4],
        radius_xl: [c.radius; 4],
    }
}

fn srgba(c: lume_tokens::Color) -> Srgba {
    Srgba::new(c.r, c.g, c.b, c.a)
}

/// The theme in the tokens' colours. `build` works out what is written, the
/// buttons and the veils from the grounds by rules of its own: those that the
/// look draws are put in their place.
fn dressed(mut theme: Theme, look: &look::Look) -> Theme {
    use cosmic_theme::{Component, Container};
    let c = |name: &str| srgba(look.color(name).expect("a colour of the look"));
    let (ink, line, accent) = (c("ink"), c("solid-line"), c("accent"));
    let off = |c: Srgba| Srgba::new(c.red, c.green, c.blue, c.alpha * 0.5);
    let raised = |b: &mut Component| {
        b.base = c("solid-base");
        b.hover = c("solid-hover");
        b.pressed = c("solid-pressed");
        b.selected = c("solid-chosen");
        b.selected_text = ink;
        b.on = ink;
        b.on_disabled = off(ink);
        b.disabled = c("solid-pressed");
        b.divider = line;
        b.border = line;
        b.disabled_border = line;
        b.focus = accent;
    };
    let veiled = |b: &mut Component| {
        b.hover = c("fill");
        b.pressed = c("fill-2");
        b.selected = c("chosen");
        b.on = ink;
        b.on_disabled = off(ink);
        b.divider = line;
        b.focus = accent;
    };
    let solid = |b: &mut Component, [base, hover, pressed, on]: [&str; 4]| {
        b.base = c(base);
        b.border = c(base);
        b.hover = c(hover);
        b.selected = c(hover);
        b.pressed = c(pressed);
        b.on = c(on);
        b.on_disabled = off(c(on));
        b.disabled = off(c(base));
        b.focus = accent;
    };
    raised(&mut theme.button);
    for b in [&mut theme.icon_button, &mut theme.text_button, &mut theme.list_button, &mut theme.link_button] {
        veiled(b);
    }
    theme.link_button.on = c("accent-text");
    theme.text_button.on = ink;
    for b in [&mut theme.accent, &mut theme.accent_button] {
        solid(b, ["accent", "accent-hover", "accent-pressed", "on-accent"]);
    }
    // What this colour writes is `danger`; what it fills, the solid red.
    solid(&mut theme.destructive_button, ["danger-solid", "danger-hover", "danger-pressed", "on-danger"]);
    // The grounds are libcosmic's own to write: they go through the form they
    // have on disk. The see-through ones too, as solid: no glass is asked for.
    let mut value = serde_json::to_value(&theme).expect("a theme is written");
    for (names, base) in [
        (["background", "transparent_background"], "page"),
        (["primary", "transparent_primary"], "card"),
        (["secondary", "transparent_secondary"], "solid-fill"),
    ] {
        for name in names {
            let mut ground: Container = serde_json::from_value(value[name].take()).expect("a ground is read");
            ground.base = c(base);
            ground.on = ink;
            ground.divider = line;
            // The menus' and the lists' items lie on these.
            let item = &mut ground.component;
            item.base = c(base);
            item.hover = c("solid-fill-2");
            item.pressed = c("solid-pressed");
            item.on = ink;
            item.on_disabled = off(ink);
            item.divider = line;
            item.border = line;
            item.selected = c("solid-chosen");
            item.focus = accent;
            value[name] = serde_json::to_value(ground).expect("a ground is written");
        }
    }
    serde_json::from_value(value).expect("a theme is read")
}

fn builder(inp: &Inputs, dark: bool, icons_name: &str) -> ThemeBuilder {
    let (base, bg, primary, secondary, success, danger, icons) = if dark {
        (ThemeBuilder::dark(), lume::DARK_BG, lume::DARK_PRIMARY, lume::DARK_SECONDARY, lume::DARK_SUCCESS, lume::DARK_DANGER, lume::ICONS_DARK)
    } else {
        (ThemeBuilder::light(), lume::LIGHT_BG, lume::LIGHT_PRIMARY, lume::LIGHT_SECONDARY, lume::LIGHT_SUCCESS, lume::LIGHT_DANGER, lume::ICONS_LIGHT)
    };
    let accent = inp.accent(dark);
    let set = lume_tokens::now();
    let nevoa = set.nevoa().then(|| look::Look::new(set, dark, accent));
    let of = |name: &str, today: Srgba| nevoa.as_ref().and_then(|l| l.color(name)).map_or(today, srgba);
    let bg = of("page", rgba(bg));
    let primary = of("card", rgba(primary));
    let secondary = of("solid-fill", rgba(secondary));
    let success = of("success", hex(success).unwrap().into()).color;
    let danger = of("danger", hex(danger).unwrap().into()).color;
    let warn = nevoa.as_ref().and_then(|l| l.color("warn")).map(|c| srgba(c).color);
    let mut b = base
        .accent(Srgb::new(accent.r, accent.g, accent.b))
        .bg_color(bg)
        .primary_container_bg(primary)
        .success(success)
        .destructive(danger)
        .corner_radii(if nevoa.is_some() { token_radii(set) } else { radii() })
        // GNOME's interface weight: Regular (was Medium, heavier than GNOME).
        .font(font(&inp.ui_font, FontWeight::Normal))
        .mono_font(font(lume::MONO_FONT, FontWeight::Normal))
        .icon_theme(icons_name);
    let _ = icons;
    b.secondary_container_bg = Some(secondary);
    b.warning = warn.or(b.warning);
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

/// What `build` leaves for last: the tokens', or GNOME's text until then.
fn finished(theme: Theme, inp: &Inputs, dark: bool) -> Theme {
    let set = lume_tokens::now();
    if set.nevoa() { dressed(theme, &look::Look::new(set, dark, inp.accent(dark))) } else { gnome_text(theme, dark) }
}

/// Whose values the themes on disk are, for the stamp: a build with others
/// writes them again. The number goes up when the same tokens are used in
/// another way (2: a link's colour). Empty in `hoje`, whose stamp stays the one there is.
fn look_stamp() -> String {
    if lume_tokens::now().nevoa() { format!(" {} 2", lume_tokens::values::STAMP) } else { String::new() }
}

/// The files of the four folders of the theme, by their path from `cosmic`.
type Files = std::collections::BTreeMap<String, Vec<u8>>;

/// The names of the icons and of the pointer: another program's there are no
/// reason to write the rest again. (The ones chosen in Settings are not there:
/// it writes them in `v1`, and these are `v2`.)
fn is_icons(name: &str) -> bool {
    name.ends_with("/icon_theme") || name.ends_with("/cursor_theme")
}

/// Those under `base`, None when a folder cannot be read.
fn files(base: &Path) -> Option<Files> {
    let mut found = Files::new();
    let folders = [
        (cosmic_theme::DARK_THEME_BUILDER_ID, ThemeBuilder::VERSION),
        (cosmic_theme::LIGHT_THEME_BUILDER_ID, ThemeBuilder::VERSION),
        (cosmic_theme::DARK_THEME_ID, Theme::VERSION),
        (cosmic_theme::LIGHT_THEME_ID, Theme::VERSION),
    ];
    for (id, version) in folders {
        let folder = format!("{id}/v{version}");
        for key in std::fs::read_dir(base.join("cosmic").join(&folder)).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file()) {
            let name = key.file_name()?.to_string_lossy().into_owned();
            if !name.starts_with('.') {
                found.insert(format!("{folder}/{name}"), std::fs::read(&key).ok()?);
            }
        }
    }
    Some(found)
}

fn config_base() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    base.unwrap_or_else(|| Path::new(&home()).join(".config"))
}

fn on_disk() -> Option<Files> {
    files(&config_base())
}

/// Writes in `base` those of `files` that are not there as they are, all of
/// them if `all`: every one that changes is read again by every COSMIC app
/// that is open. Each is whole or not there; none is waited for on the disk,
/// because one that is lost with the power is seen by the stamp and written
/// again at the next login: that holds while `lume-session-comp` runs this
/// program there (the path unit only follows changes).
fn write_changed(base: &Path, wanted: &Files, all: bool) -> std::io::Result<()> {
    for (name, text) in wanted {
        let path = base.join("cosmic").join(name);
        if !all && std::fs::read(&path).is_ok_and(|now| now == *text) {
            continue;
        }
        let folder = path.parent().unwrap_or(base);
        std::fs::create_dir_all(folder)?;
        // A name that cosmic-config does not take for a key.
        let aside = folder.join(format!(".atomicwrite-lume.{}", std::process::id()));
        if let Err(e) = std::fs::write(&aside, text).and_then(|()| std::fs::rename(&aside, &path)) {
            let _ = std::fs::remove_file(&aside);
            return Err(e);
        }
    }
    Ok(())
}

/// Whether everything that was written is on disk as it was written.
fn holds(disk: &Files, written: &Files) -> bool {
    !written.is_empty() && written.iter().filter(|(name, _)| !is_icons(name)).all(|(name, text)| disk.get(name) == Some(text))
}

/// The stamp of `inputs` with the theme of `disk`: one that another program
/// wrote over is seen, because the number is no longer its files'.
fn stamp(inputs: &str, disk: &Files) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for bytes in disk.iter().filter(|(name, _)| !is_icons(name)).flat_map(|(name, text)| [name.as_bytes(), text]) {
        for b in bytes.iter().chain(&[0]) {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{inputs}\n{hash:016x}")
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

/// Writes the themes, and says what was written: they are made in a folder of
/// this run's own, which no other program knows, and only what differs goes
/// from there to its place. None when there is no such folder: then everything
/// is written, straight to its place.
fn apply_themes(inp: &Inputs, icon_themes: &[String; 2], all: bool) -> Result<Option<Files>, String> {
    let err = |what: &str, e: cosmic_config::Error| format!("{what}: {e:?}");
    // In memory when there is where: cosmic-config waits for the disk at each
    // of the 145 files.
    let memory = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir());
    let aside = memory.unwrap_or_else(|| Path::new(&home()).join(".cache/lumeos")).join(format!("lume-cosmic-theme.{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&aside);
    let written = write_themes(inp, icon_themes, |id, version| Config::with_custom_path(id, version, aside.clone())).ok().and_then(|()| files(&aside));
    let _ = std::fs::remove_dir_all(&aside);
    match &written {
        Some(themes) => write_changed(&config_base(), themes, all).map_err(|e| format!("write theme: {e}"))?,
        None => write_themes(inp, icon_themes, Config::new)?,
    }

    let tk = Config::new("com.system76.CosmicTk", 1).map_err(|e| err("toolkit config", e))?;
    set_bool_if_changed(&tk, "apply_theme_global", false).map_err(|e| err("apply_theme_global", e))?;
    set_bool_if_changed(&tk, "show_minimize", false).map_err(|e| err("show_minimize", e))?;
    set_bool_if_changed(&tk, "show_maximize", false).map_err(|e| err("show_maximize", e))?;
    set_density_if_changed(&tk, "header_size", Density::Compact).map_err(|e| err("header_size", e))?;
    set_density_if_changed(&tk, "interface_density", Density::Compact).map_err(|e| err("interface_density", e))?;
    Ok(written)
}

/// The dark and the light one, each with its builder, in the folders `open`
/// gives for an id and a version.
fn write_themes(inp: &Inputs, icon_themes: &[String; 2], open: impl Fn(&str, u64) -> Result<Config, cosmic_config::Error>) -> Result<(), String> {
    let err = |what: &str, e: cosmic_config::Error| format!("{what}: {e:?}");
    for dark in [true, false] {
        let b = builder(inp, dark, &icon_themes[if dark { 0 } else { 1 }]);
        let (builder_id, theme_id) = if dark {
            (cosmic_theme::DARK_THEME_BUILDER_ID, cosmic_theme::DARK_THEME_ID)
        } else {
            (cosmic_theme::LIGHT_THEME_BUILDER_ID, cosmic_theme::LIGHT_THEME_ID)
        };
        let bcfg = open(builder_id, ThemeBuilder::VERSION).map_err(|e| err("builder config", e))?;
        let tcfg = open(theme_id, Theme::VERSION).map_err(|e| err("theme config", e))?;
        b.write_entry(&bcfg).map_err(|e| err("write builder", e))?;
        finished(b.build(), inp, dark).write_entry(&tcfg).map_err(|e| err("write theme", e))?;
    }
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
    if arg == "--files" {
        for (name, path) in files::list(lume_tokens::now()) {
            println!("{name} {path}");
        }
        return;
    }
    if arg == "--file" {
        match files::text(lume_tokens::now(), inp.accents, &std::env::args().nth(2).unwrap_or_default()) {
            Ok(text) => {
                use std::io::Write;
                // A pipe that closes halfway is an error too: who reads it
                // must not take half a file for a whole one.
                if std::io::stdout().write_all(text.as_bytes()).is_ok() {
                    return;
                }
            }
            Err(e) => eprintln!("lume-cosmic-theme: {e}"),
        }
        std::process::exit(1);
    }
    // Keep `inp.dark` OUT of the theme-builder stamp so toggling Light <-> Dark
    // never rewrites all ~145 Dark/Light RON files (avoiding an uncoalesced
    // libcosmic inotify + wgpu redraw storm across every open app).
    let stamp_path = format!("{}/.cache/lumeos/cosmic-theme.stamp", home());
    let (dark_icons, dark_mtime) = icon_overlay("dark");
    let (light_icons, light_mtime) = icon_overlay("light");
    // Without the icons it says so: it is written again once they are there.
    let icons = if has_icons(&dark_icons) && has_icons(&light_icons) { "" } else { " no icons" };
    let theme_stamp = format!("v8 {} {} {} {dark_mtime} {light_mtime}{icons}{}", inp.accent(true).hex(), inp.accent(false).hex(), inp.ui_font, look_stamp());
    // The stamp says what was written last, by this program; the disk, whether
    // it is still there.
    let written = std::fs::read_to_string(&stamp_path).ok();
    let need_themes = arg == "--force" || written.is_none() || written != on_disk().map(|disk| stamp(&theme_stamp, &disk));

    if need_themes {
        let ours = match apply_themes(&inp, &[icons_or_kept(dark_icons, true), icons_or_kept(light_icons, false)], arg == "--force") {
            Ok(written) => written,
            Err(e) => {
                eprintln!("lume-cosmic-theme: {e}");
                std::process::exit(1);
            }
        };
        if let Some(dir) = Path::new(&stamp_path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Only what was read and found to be this program's is stamped: another
        // one that wrote in the meantime must not pass for it. Without a stamp,
        // it is written again next time.
        let _ = match on_disk().zip(ours).filter(|(disk, ours)| holds(disk, ours)) {
            Some((disk, _)) => std::fs::write(&stamp_path, stamp(&theme_stamp, &disk)),
            None => {
                eprintln!("lume-cosmic-theme: the theme on disk is not the one written: it is written again next time");
                std::fs::remove_file(&stamp_path)
            }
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
    use lume_tokens::Color;

    fn inputs(accent: Option<&str>) -> Inputs {
        Inputs { accents: [true, false].map(|dark| lume_tokens::accent(accent, dark)), dark: true, ui_font: lume::UI_FONT.into() }
    }

    fn near(a: Srgba, b: Color) -> bool {
        [(a.red, b.r), (a.green, b.g), (a.blue, b.b), (a.alpha, b.a)].iter().all(|(a, b)| (a - b).abs() < 1.0 / 255.0)
    }

    #[test]
    fn without_a_choice_the_accent_is_the_token_s() {
        let token = [true, false].map(|dark| lume_tokens::accent(None, dark));
        for none in [serde_json::Value::Null, serde_json::json!({}), serde_json::json!({"accent": ""})] {
            assert_eq!(accents(&none), token);
        }
        assert_eq!(accents(&serde_json::json!({"accent": "#006ECE"})).map(|c| c.hex()), ["#006ECE", "#006ECE"]);
    }

    /// The COSMIC theme that is written has the tokens' colours, and reads.
    #[test]
    fn the_theme_is_the_tokens() {
        let set = lume_tokens::now();
        for accent in [None, Some("#FFD60A"), Some("#006ECE")] {
            let inp = inputs(accent);
            for dark in [true, false] {
                let theme = finished(builder(&inp, dark, "x").build(), &inp, dark);
                if !set.nevoa() {
                    // Today's: untouched by all this.
                    let bg = if dark { lume::DARK_BG } else { lume::LIGHT_BG };
                    // libcosmic keeps it in 8 bits.
                    assert!(near(theme.background(false).base, Color::new(bg[0], bg[1], bg[2], 1.0)), "dark {dark}: the window");
                    assert_eq!(theme.corner_radii, radii());
                    continue;
                }
                let look = look::Look::new(set, dark, inp.accent(dark));
                let c = |n: &str| look.color(n).unwrap();
                for (what, got, want) in [
                    ("window", theme.background(false).base, "page"),
                    ("card", theme.primary(false).base, "card"),
                    ("text", theme.background(false).on, "ink"),
                    ("text on a card", theme.primary(false).on, "ink"),
                    ("a menu's item", theme.background(false).component.on, "ink"),
                    ("button", theme.button.base, "solid-base"),
                    ("button's label", theme.button.on, "ink"),
                    ("accent", theme.accent_button.base, "accent"),
                    ("on the accent", theme.accent_button.on, "on-accent"),
                    ("danger", theme.destructive_button.base, "danger-solid"),
                    ("on danger", theme.destructive_button.on, "on-danger"),
                ] {
                    assert!(near(got, c(want)), "{what}, dark {dark}, {accent:?}: {got:?} is not {want} {:?}", c(want));
                }
                assert_eq!(theme.corner_radii.radius_xl, [set.control.radius; 4]);
                // Written by COSMIC's configuration and read again whole.
                let text = serde_json::to_string(&theme).unwrap();
                assert!(serde_json::from_str::<Theme>(&text).is_ok());
                assert!(!theme.frosted_windows, "no glass is asked for");
            }
        }
    }

    /// Another program that writes between this one's writing and its stamp.
    #[test]
    fn only_what_was_written_is_stamped() {
        let base = std::env::temp_dir().join(format!("lume-cosmic-holds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let icons = [String::from("a"), String::from("b")];
        let write = |font: &str, to: &str| {
            let inp = read_inputs(&serde_json::json!({ "ui_font": font }));
            write_themes(&inp, &icons, |id, version| Config::with_custom_path(id, version, base.join(to))).unwrap();
            files(&base.join(to)).unwrap()
        };
        let ours = write("Adwaita Sans", "ours");
        assert!(ours.len() > 100, "{} files", ours.len());
        assert!(holds(&write("Adwaita Sans", "disk"), &ours), "the same theme, written twice, is not the same");
        let mut more = ours.clone();
        more.insert("of a newer version".into(), Vec::new());
        more.insert(ours.keys().find(|n| is_icons(n)).unwrap().clone(), b"\"Papirus\"".to_vec());
        assert!(holds(&more, &ours));

        let other = write("SF Pro Text", "disk");
        assert!(!holds(&other, &ours));
        assert_ne!(stamp("same", &other), stamp("same", &ours));
        for name in ours.keys().filter(|n| n.ends_with("/font")) {
            let mut one = ours.clone();
            one.insert(name.clone(), other[name].clone());
            assert!(!holds(&one, &ours), "{name} of another's");
            one.remove(name);
            assert!(!holds(&one, &ours), "{name} missing");
        }
        assert!(!holds(&ours, &Files::new()), "nothing written holds nothing");
        let _ = std::fs::remove_dir_all(&base);
    }
}
