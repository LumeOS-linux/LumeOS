//! Appearance (AppearancePage.qml): dark mode and accent, transparency and
//! blur, fonts, icon and cursor themes, animations.
//!
//! The shell's keys (accent, shell_opacity, blur_*, ui_font, *_animations)
//! go to settings.json, which the shell watches and applies. GTK's go to
//! gsettings, as the QML page does; the cursor to Hyprland too.

use std::process::Command;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Subscription, Task};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::color_picker::{PickerMsg, PickerState};
use crate::look::{Look, parse_hex};
use crate::mini;
use crate::widgets::{FONT_ROW, FONT_SUB, RADIUS_TOOLBAR, SLIDER_COMPACT_W, card, page, row, slider, switch_row};
use lume_shell_core::{dock, hypr, island_glass, popup_glass};
use lume_shell_core::monitors::lume_wm;

/// The accent as the page shows it and lume-comp is told: the one chosen, or
/// the token's, which stays out of settings.json.
fn accent_hex(store: &lume_settings_core::store::Store, dark: bool) -> String {
    lume_tokens::accent(store.get("accent").and_then(serde_json::Value::as_str), dark).hex()
}

/// The accent swatches (the QML's list, in its order).
pub(crate) const SWATCHES: [&str; 9] =
    ["#0088FF", "#3E86BE", "#009688", "#4CAF50", "#FF7043", "#E53935", "#E91E63", "#7E57C2", "#607D8B"];
/// The new look's swatch, and a theme's picture: its height, and how wide the
/// screen in it is.
const SWATCH: f32 = 24.0;
const THEME_H: f32 = 132.0;
const THEME_SCREEN: f32 = 1060.0;
const CURSOR_SIZES: [u32; 4] = [24, 32, 48, 64];
const TEXT_SIZE_MIN: f32 = 10.5;
const TEXT_SIZE_MAX: f32 = 18.0;
const TEXT_SIZE_DEFAULT: f32 = 13.0;
const TEXT_SIZE_STEP: f32 = 0.5;
/// Temporarily locks shell transparency and blur controls OFF while blur &
/// transparency are being reworked.
const BLUR_TRANSPARENCY_LOCKED: bool = true;

/// What is read from the system once per visit.
#[derive(Debug, Clone, Default)]
pub struct System {
    pub dark: bool,
    pub fonts: Vec<String>,
    pub icon_themes: Vec<String>,
    pub cursor_themes: Vec<String>,
    pub ui_font: String,
    pub mono_font: String,
    pub icon_theme: String,
    pub cursor_theme: String,
    pub cursor_size: u32,
}

pub struct Page {
    sys: System,
    /// The accent field being typed.
    hex: String,
    /// The transparency slider while dragged (written on release).
    transparency: Option<f32>,
    blur_level: Option<f32>,
    /// The Dock's exception to Shell transparency and its blur, while dragged.
    dock_transparency: Option<f32>,
    dock_blur: Option<f32>,
    /// The popups' material (F70), the same way, while dragged.
    popup_transparency: Option<f32>,
    popup_blur: Option<f32>,
    /// The island's Liquid Glass (F73), the same way, while dragged.
    island_transparency: Option<f32>,
    island_blur: Option<f32>,
    /// The Spotlight's blur, the same way, while dragged.
    spotlight_blur: Option<f32>,
    cursor_sizes: Vec<String>,
    picker: Option<PickerState>,
    /// The wallpapers in the two themes' pictures, light and dark, and the
    /// files they are of.
    walls: [(String, Option<widget::image::Handle>); 2],
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Box<System>),
    Walls([(String, Option<widget::image::Handle>); 2]),
    Dark(bool),
    Accent(&'static str),
    HexInput(String),
    HexSubmit,
    OpenPicker,
    Picker(PickerMsg),
    Transparency(f32),
    TransparencyDone,
    Blur(bool),
    BlurWindows(bool),
    BlurLevel(f32),
    BlurLevelDone,
    DockTransparency(f32),
    DockTransparencyDone,
    DockBlur(f32),
    DockBlurDone,
    PopupTransparency(f32),
    PopupTransparencyDone,
    PopupBlur(f32),
    PopupBlurDone,
    IslandTransparency(f32),
    IslandTransparencyDone,
    IslandBlur(f32),
    IslandBlurDone,
    SpotlightBlur(f32),
    SpotlightBlurDone,
    UiFont(usize),
    MonoFont(usize),
    TextSize(f32),
    IconTheme(usize),
    Cursor(usize),
    CursorSize(usize),
    Animations(&'static str, bool),
    Done,
}

fn send_lume_action(action: lume_wm::WmAction) -> Task<Msg> {
    if !hypr::is_lume_comp() {
        return Task::none();
    }
    Task::future(async move {
        if let Err(err) = lume_wm::lume_comp::send_action(action).await {
            log::warn!("lume-comp appearance action failed: {err}");
        }
        Msg::Done
    })
}

fn write_cosmic_dark_mode(dark: bool) {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    let path = base.join("cosmic/com.system76.CosmicTheme.Mode/v1/is_dark");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, if dark { "true\n" } else { "false\n" });
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InterfaceGSettings {
    dark: bool,
    ui_font: String,
    mono_font: String,
    icon_theme: String,
    cursor_theme: String,
    cursor_size: u32,
}

impl Default for InterfaceGSettings {
    fn default() -> Self {
        Self {
            dark: false,
            ui_font: String::new(),
            mono_font: String::new(),
            icon_theme: String::new(),
            cursor_theme: String::new(),
            cursor_size: 24,
        }
    }
}

fn parse_interface_gsettings(raw: &str) -> InterfaceGSettings {
    let mut out = InterfaceGSettings::default();
    for line in raw.lines() {
        let Some(rest) = line.trim().strip_prefix("org.gnome.desktop.interface ") else {
            continue;
        };
        let Some((key, val)) = rest.split_once(' ') else {
            continue;
        };
        let val = val.trim().trim_matches('\'');
        match key {
            "color-scheme" => out.dark = val == "prefer-dark",
            "font-name" => out.ui_font = family(val),
            "monospace-font-name" => out.mono_font = family(val),
            "icon-theme" => out.icon_theme = val.to_string(),
            "cursor-theme" => out.cursor_theme = val.to_string(),
            "cursor-size" => {
                if let Ok(n) = val.strip_prefix("uint32 ").unwrap_or(val).trim().parse::<u32>() {
                    out.cursor_size = n;
                }
            }
            _ => {}
        }
    }
    out
}

fn read_interface_gsettings() -> InterfaceGSettings {
    Command::new("gsettings")
        .args(["list-recursively", "org.gnome.desktop.interface"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_interface_gsettings(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

/// The whole desktop to light or dark, the way the shell does it:
/// toggle-theme (gsettings + COSMIC's mode + kitty, Hyprland, Qt...).
/// Without the script, at least the gsettings key.
fn toggle_theme(dark: bool) {
    if hypr::is_lume_comp() {
        write_cosmic_dark_mode(dark);
        gsettings_set("color-scheme", if dark { "prefer-dark" } else { "prefer-light" });
    }
    let mode = if dark { "dark" } else { "light" };
    let script = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/bin/toggle-theme");
    match Command::new(&script).args(["-q", mode]).stdin(std::process::Stdio::null()).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => {
            log::debug!("{}: {e}", script.display());
            if !hypr::is_lume_comp() {
                gsettings_set("color-scheme", if dark { "prefer-dark" } else { "prefer-light" });
            }
        }
    }
}

/// Waited for on a thread of its own: this process stays for the session, and
/// so would the zombie of a child never reaped.
fn gsettings_set(key: &str, value: &str) {
    let mut cmd = Command::new("gsettings");
    cmd.args(["set", "org.gnome.desktop.interface", key, value]);
    std::thread::spawn(move || {
        let _ = cmd.status();
    });
}

/// "SF Pro Text 10" → "SF Pro Text".
fn family(font: &str) -> String {
    match font.rsplit_once(' ') {
        Some((f, size)) if size.parse::<f32>().is_ok() => f.to_string(),
        _ => font.to_string(),
    }
}

/// Theme directories under the icon roots: `index.theme` marks icon themes
/// and a `cursors` subfolder marks cursor themes. Single directory pass.
fn scan_themes() -> (Vec<String>, Vec<String>) {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut icons = Vec::new();
    let mut cursors = Vec::new();
    for root in ["/usr/share/icons".to_string(), format!("{home}/.local/share/icons")] {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let has_icon = path.join("index.theme").exists();
            let has_cursor = path.join("cursors").exists();
            if has_icon || has_cursor {
                let name = entry.file_name().to_string_lossy().into_owned();
                if has_icon {
                    icons.push(name.clone());
                }
                if has_cursor {
                    cursors.push(name);
                }
            }
        }
    }
    icons.sort();
    icons.dedup();
    cursors.sort();
    cursors.dedup();
    (icons, cursors)
}

fn fonts() -> Vec<String> {
    let raw = Command::new("fc-list")
        .args([":", "family"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    // "Family,Alias" per face: the primary family, once.
    let mut v: Vec<String> =
        raw.lines().filter_map(|l| l.split(',').next()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup();
    v
}

fn read_system() -> System {
    // Run `fc-list : family` in parallel with the single batched `gsettings
    // list-recursively` call and the icon/cursor directory scan.
    let (fonts, (gs, (icon_themes, cursor_themes))) = std::thread::scope(|scope| {
        let fonts_job = scope.spawn(fonts);
        let gs = read_interface_gsettings();
        let themes = scan_themes();
        let fonts = fonts_job.join().unwrap_or_default();
        (fonts, (gs, themes))
    });
    System {
        dark: gs.dark,
        fonts,
        icon_themes,
        cursor_themes,
        ui_font: gs.ui_font,
        mono_font: gs.mono_font,
        icon_theme: gs.icon_theme,
        cursor_theme: gs.cursor_theme,
        cursor_size: gs.cursor_size,
    }
}

fn read() -> Task<Msg> {
    Task::future(async { Msg::Read(Box::new(tokio::task::spawn_blocking(read_system).await.unwrap_or_default())) })
}

/// Snap a UI text size in px to the nearest `0.5 px` increment.
fn snap_half(px: f32) -> f32 {
    (px * 2.0).round() / 2.0
}

/// Convert UI text size in px (at 96 dpi) to GNOME points rounded to 0.125 pt
/// (`12.5 px -> 9.375`, `13 px -> 9.75`, `14 px -> 10.5`, `16 px -> 12`).
fn px_to_pt(px: f32) -> f32 {
    (px * 0.75 * 8.0).round() / 8.0
}

fn ui_font_size_px(store: &lume_settings_core::store::Store) -> f32 {
    snap_half(
        store
            .f64("ui_font_size", f64::from(TEXT_SIZE_DEFAULT))
            .clamp(f64::from(TEXT_SIZE_MIN), f64::from(TEXT_SIZE_MAX)) as f32,
    )
}

fn text_size_label(px: f32) -> String {
    let px = snap_half(px);
    let num = if (px - px.round()).abs() < 0.01 {
        format!("{}", px.round() as i32)
    } else {
        format!("{px:.1}")
    };
    let pct = (((px - TEXT_SIZE_DEFAULT) / TEXT_SIZE_DEFAULT) * 100.0).round() as i32;
    if pct == 0 {
        format!("{num} px (Default)")
    } else if pct > 0 {
        format!("{num} px (+{pct}%)")
    } else {
        format!("{num} px ({pct}%)")
    }
}

fn index_of(list: &[String], v: &str) -> Option<usize> {
    list.iter().position(|s| s == v)
}

impl Page {
    /// Writes the Dock transparency slider let go (a transparency, in %) as the plate's opacity,
    /// at least dock::TRANSPARENCY_MIN, if it changed. Whether it wrote.
    fn write_dock_transparency(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.dock_transparency.take() else { return false };
        let opacity =
            ((1.0 - f64::from(v) / 100.0).clamp(f64::from(dock::TRANSPARENCY_MIN), 1.0) * 100.0).round() / 100.0;
        let now = dock::DockConfig::from_store(&ctx.store).transparency;
        let changed = (opacity - f64::from(now)).abs() > 0.001;
        if changed {
            ctx.set("dock_transparency", json!(opacity));
        }
        changed
    }

    /// Writes the Dock blur slider let go (1 to dock::BLUR_STRENGTH_MAX), if it changed. Whether
    /// it wrote.
    fn write_dock_blur(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.dock_blur.take() else { return false };
        let level = v.round().clamp(1.0, f32::from(dock::BLUR_STRENGTH_MAX)) as i64;
        let changed = level != i64::from(dock::DockConfig::from_store(&ctx.store).blur_strength);
        if changed {
            ctx.set("dock_blur_strength", json!(level));
        }
        changed
    }

    /// Writes the Popup transparency slider let go (a transparency, in %) as the cards' opacity,
    /// at least popup_glass::TRANSPARENCY_MIN, if it changed.
    /// Whether it wrote.
    fn write_popup_transparency(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.popup_transparency.take() else { return false };
        let opacity = ((1.0 - f64::from(v) / 100.0).clamp(f64::from(popup_glass::TRANSPARENCY_MIN), 1.0) * 100.0)
            .round()
            / 100.0;
        let now = popup_glass::PopupGlassConfig::from_store(&ctx.store).transparency;
        let changed = now.is_none_or(|now| (opacity - f64::from(now)).abs() > 0.001);
        if changed {
            ctx.set(popup_glass::TRANSPARENCY_KEY, json!(opacity));
        }
        changed
    }

    /// Writes the Popup blur slider let go (1 to popup_glass::BLUR_STRENGTH_MAX), if it changed.
    /// Whether it wrote.
    fn write_popup_blur(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.popup_blur.take() else { return false };
        let level = v.round().clamp(1.0, f32::from(popup_glass::BLUR_STRENGTH_MAX)) as i64;
        let changed = level != i64::from(popup_glass::PopupGlassConfig::from_store(&ctx.store).blur_strength);
        if changed {
            ctx.set(popup_glass::BLUR_KEY, json!(level));
        }
        changed
    }

    /// Writes the Island transparency slider let go (a transparency, in %) as the island card's
    /// opacity, at least island_glass::TRANSPARENCY_MIN, if it changed. Whether it wrote.
    fn write_island_transparency(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.island_transparency.take() else { return false };
        let opacity = ((1.0 - f64::from(v) / 100.0).clamp(f64::from(island_glass::TRANSPARENCY_MIN), 1.0) * 100.0)
            .round()
            / 100.0;
        let now = island_glass::IslandGlassConfig::from_store(&ctx.store).transparency;
        let changed = (opacity - f64::from(now)).abs() > 0.001;
        if changed {
            ctx.set(island_glass::TRANSPARENCY_KEY, json!(opacity));
        }
        changed
    }

    /// Writes the Island blur slider let go (1 to island_glass::BLUR_STRENGTH_MAX), if it changed.
    /// Whether it wrote.
    fn write_island_blur(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.island_blur.take() else { return false };
        let level = v.round().clamp(1.0, f32::from(island_glass::BLUR_STRENGTH_MAX)) as i64;
        let changed = level != i64::from(island_glass::IslandGlassConfig::from_store(&ctx.store).blur_strength);
        if changed {
            ctx.set(island_glass::BLUR_KEY, json!(level));
        }
        changed
    }

    /// Writes the Spotlight blur slider let go (1 to popup_glass::BLUR_STRENGTH_MAX), if it
    /// changed. Whether it wrote.
    fn write_spotlight_blur(&mut self, ctx: &mut Ctx) -> bool {
        let Some(v) = self.spotlight_blur.take() else { return false };
        let level = v.round().clamp(1.0, f32::from(popup_glass::BLUR_STRENGTH_MAX)) as i64;
        let changed =
            level != i64::from(popup_glass::PopupGlassConfig::from_store(&ctx.store).spotlight_blur_strength);
        if changed {
            ctx.set(popup_glass::SPOTLIGHT_BLUR_KEY, json!(level));
        }
        changed
    }

    /// lume-comp reads the popups' keys from settings.json at most four times a second, while
    /// drawing: told now (the same SetBlur the Dock's use), an open popup shows them at once.
    fn tell_comp(ctx: &Ctx) -> Task<Msg> {
        let enabled = ctx.store.bool("blur_enabled", hypr::is_lume_comp());
        send_lume_action(lume_wm::WmAction::SetBlur { enabled })
    }

    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            sys: System { dark: ctx.look.dark, cursor_size: 24, ..Default::default() },
            hex: accent_hex(&ctx.store, ctx.look.dark),
            transparency: None,
            blur_level: None,
            dock_transparency: None,
            dock_blur: None,
            popup_transparency: None,
            popup_blur: None,
            island_transparency: None,
            island_blur: None,
            spotlight_blur: None,
            cursor_sizes: CURSOR_SIZES.iter().map(u32::to_string).collect(),
            picker: None,
            walls: Default::default(),
        };
        (page, Task::batch([read(), walls()]))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.hex = accent_hex(&ctx.store, ctx.look.dark);
        self.picker = None;
        Task::batch([read(), walls()])
    }

    pub fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    pub fn picker_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        self.picker.as_ref().map(|p| p.view(look, Msg::Picker))
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(sys) => self.sys = *sys,
            Msg::Walls(walls) => self.walls = walls,
            Msg::Dark(on) => {
                toggle_theme(on);
                self.sys.dark = on;
                let accent = self.turn(on, ctx);
                return send_lume_action(lume_wm::WmAction::SetTheme { dark: on, accent });
            }
            Msg::Accent(hex) => return self.set_accent(hex, ctx),
            Msg::HexInput(s) => self.hex = s,
            Msg::HexSubmit => {
                let t = self.hex.trim();
                let t = if t.starts_with('#') { t.to_string() } else { format!("#{t}") };
                // Enter on what is there already is no choice.
                if t.eq_ignore_ascii_case(&accent_hex(&ctx.store, ctx.look.dark)) {
                    self.hex = t.to_uppercase();
                } else if t.len() == 7 && parse_hex(&t).is_some() {
                    return self.set_accent(&t.to_uppercase(), ctx);
                } else {
                    self.hex = accent_hex(&ctx.store, ctx.look.dark);
                }
            }
            Msg::OpenPicker => {
                self.picker = Some(PickerState::from_hex("Accent color", &self.hex, ctx.look.accent));
            }
            Msg::Picker(pm) => {
                if let Some(p) = self.picker.as_mut()
                    && let Some(done) = p.update(pm)
                {
                    self.picker = None;
                    if let Some(hex) = done {
                        return self.set_accent(&hex, ctx);
                    }
                }
            }
            Msg::Transparency(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.transparency = Some(v);
                }
            }
            Msg::TransparencyDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp())
                    && let Some(v) = self.transparency.take()
                {
                    let opacity = ((1.0 - v as f64 / 100.0).clamp(0.5, 1.0) * 100.0).round() / 100.0;
                    // Only a real change is written, as the QML does: each
                    // write rewrites settings.json, which the shell reloads.
                    if (opacity - ctx.store.f64("shell_opacity", f64::from(lume_ui::tokens::shell::OPACITY))).abs() > 0.001 {
                        ctx.set("shell_opacity", json!(opacity));
                    }
                }
            }
            Msg::Blur(on) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    ctx.set("blur_enabled", json!(on));
                    return send_lume_action(lume_wm::WmAction::SetBlur { enabled: on });
                }
            }
            Msg::BlurWindows(on) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    ctx.set("blur_windows", json!(on));
                }
            }
            Msg::BlurLevel(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.blur_level = Some(v);
                }
            }
            Msg::DockTransparency(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.dock_transparency = Some(v);
                }
            }
            Msg::DockTransparencyDone => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.write_dock_transparency(ctx);
                }
            }
            Msg::DockBlur(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.dock_blur = Some(v);
                }
            }
            Msg::DockBlurDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp()) && self.write_dock_blur(ctx) {
                    // lume-comp reads it from settings.json at most four times a second, while
                    // drawing: told now (the same SetBlur), the Dock shows it at once.
                    let enabled = ctx.store.bool("blur_enabled", hypr::is_lume_comp());
                    return send_lume_action(lume_wm::WmAction::SetBlur { enabled });
                }
            }
            Msg::PopupTransparency(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.popup_transparency = Some(v);
                }
            }
            Msg::PopupTransparencyDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp()) && self.write_popup_transparency(ctx) {
                    return Self::tell_comp(ctx);
                }
            }
            Msg::PopupBlur(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.popup_blur = Some(v);
                }
            }
            Msg::PopupBlurDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp()) && self.write_popup_blur(ctx) {
                    return Self::tell_comp(ctx);
                }
            }
            Msg::IslandTransparency(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.island_transparency = Some(v);
                }
            }
            Msg::IslandTransparencyDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp()) && self.write_island_transparency(ctx) {
                    return Self::tell_comp(ctx);
                }
            }
            Msg::IslandBlur(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.island_blur = Some(v);
                }
            }
            Msg::IslandBlurDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp()) && self.write_island_blur(ctx) {
                    return Self::tell_comp(ctx);
                }
            }
            Msg::SpotlightBlur(v) => {
                if !BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp() {
                    self.spotlight_blur = Some(v);
                }
            }
            Msg::SpotlightBlurDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp()) && self.write_spotlight_blur(ctx) {
                    return Self::tell_comp(ctx);
                }
            }
            Msg::BlurLevelDone => {
                if (!BLUR_TRANSPARENCY_LOCKED || hypr::is_lume_comp())
                    && let Some(v) = self.blur_level.take()
                {
                    let level = v.round().clamp(1.0, 10.0) as i64;
                    if level != ctx.store.i64("blur_intensity", 5) {
                        ctx.set("blur_intensity", json!(level));
                    }
                }
            }
            Msg::UiFont(i) => {
                if let Some(f) = self.sys.fonts.get(i).cloned() {
                    let pt = px_to_pt(ui_font_size_px(&ctx.store));
                    ctx.set("ui_font", json!(f));
                    gsettings_set("font-name", &format!("{f} {pt}"));
                    self.sys.ui_font = f;
                }
            }
            Msg::MonoFont(i) => {
                if let Some(f) = self.sys.fonts.get(i).cloned() {
                    let pt = px_to_pt(ui_font_size_px(&ctx.store));
                    gsettings_set("monospace-font-name", &format!("{f} {pt}"));
                    self.sys.mono_font = f;
                }
            }
            Msg::TextSize(v) => {
                let px = snap_half(v).clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX);
                lume_ui::text::set_scale(px / TEXT_SIZE_DEFAULT);
                let prev = ui_font_size_px(&ctx.store);
                if (px - prev).abs() >= 0.25 || ctx.store.get("ui_font_size").is_none() {
                    ctx.set("ui_font_size", json!(f64::from(px)));
                    let ui_font = match ctx.store.str("ui_font", "") {
                        "" => self.sys.ui_font.as_str(),
                        f => f,
                    };
                    if !ui_font.is_empty() {
                        let pt = px_to_pt(px);
                        gsettings_set("font-name", &format!("{ui_font} {pt}"));
                    }
                }
            }
            Msg::IconTheme(i) => {
                if let Some(t) = self.sys.icon_themes.get(i).cloned() {
                    gsettings_set("icon-theme", &t);
                    write_cosmic_icon_theme(&t);
                    self.sys.icon_theme = t;
                }
            }
            Msg::Cursor(i) => {
                if let Some(t) = self.sys.cursor_themes.get(i).cloned() {
                    self.sys.cursor_theme = t;
                    self.apply_cursor();
                }
            }
            Msg::CursorSize(i) => {
                if let Some(&s) = CURSOR_SIZES.get(i) {
                    self.sys.cursor_size = s;
                    self.apply_cursor();
                }
            }
            Msg::Animations(key, on) => {
                ctx.set(key, json!(on));
                if key == "hypr_animations" {
                    return send_lume_action(lume_wm::WmAction::SetAnimations { enabled: on });
                }
            }
            Msg::Done => {}
        }
        Task::none()
    }

    /// The page on the dark theme (`on`) or the light one, and its accent:
    /// without a choice, each has its own.
    fn turn(&mut self, on: bool, ctx: &mut Ctx) -> String {
        let accent = accent_hex(&ctx.store, on);
        self.hex.clone_from(&accent);
        ctx.look = Look::new(on, lume_ui::theme::accent(Some(&accent), on));
        accent
    }

    fn set_accent(&mut self, hex: &str, ctx: &mut Ctx) -> Task<Msg> {
        ctx.set("accent", json!(hex));
        self.hex = hex.to_string();
        if let Some(c) = parse_hex(hex) {
            ctx.look = Look::new(ctx.look.dark, c);
        }
        send_lume_action(lume_wm::WmAction::SetTheme {
            dark: ctx.look.dark,
            accent: hex.to_string(),
        })
    }

    fn apply_cursor(&self) {
        let (theme, size) = (self.sys.cursor_theme.clone(), self.sys.cursor_size);
        let is_lume = hypr::is_lume_comp();
        std::thread::spawn(move || {
            let gs = |k: &str, v: &str| {
                let _ = Command::new("gsettings").args(["set", "org.gnome.desktop.interface", k, v]).status();
            };
            gs("cursor-theme", &theme);
            gs("cursor-size", &size.to_string());
            if is_lume {
                // `lume-comp` watches cosmic-config's CosmicTheme.{Dark,Light}/v1/cursor_theme
                // and CosmicComp/v1/cursor_size and reloads all seats + XWayland live.
                write_cosmic_cursor(&theme, size);
                let _ = Command::new("dbus-update-activation-environment")
                    .args(["--systemd", "XCURSOR_THEME", "XCURSOR_SIZE"])
                    .env("XCURSOR_THEME", &theme)
                    .env("XCURSOR_SIZE", size.to_string())
                    .status();
            } else {
                let _ = Command::new("hyprctl").args(["setcursor", &theme, &size.to_string()]).status();
            }
        });
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let store = &ctx.store;
        let accent = accent_hex(store, look.dark);
        let new = crate::widgets::nevoa();

        // Theme visual cards (Light / Dark) + Accent color (matches docs/settings-lume.html).
        let pictures = mini::Row::default();
        let theme_cards = widget::row::with_children(vec![
            theme_card("Light", false, !look.dark, &self.walls, &pictures, look),
            theme_card("Dark", true, look.dark, &self.walls, &pictures, look),
        ])
        .spacing(if new { 16 } else { 12 })
        .width(Length::Fill);
        // The room of the ring around the chosen one, and the drawing's.
        let theme_block = if new {
            widget::container(pictures.over(theme_cards)).padding([7, 2])
        } else {
            widget::container(theme_cards).padding([6, 0])
        };

        let swatches: Vec<Element<'a, Msg>> = SWATCHES
            .iter()
            .map(|&hex| swatch(hex, accent.eq_ignore_ascii_case(hex), look))
            .collect();
        let hex_field = crate::widgets::color_field(
            look.accent,
            self.hex.as_str(),
            Msg::HexInput,
            Msg::HexSubmit,
            Msg::OpenPicker,
            look,
        );
        let accent_controls = widget::row::with_children(vec![
            widget::row::with_children(swatches).spacing(7).align_y(Alignment::Center).into(),
            hex_field,
        ])
        .spacing(if new { 12 } else { 10 })
        .align_y(Alignment::Center);
        let accent_row = row(
            "Accent color",
            Some("Applied to selections, switches, sliders and highlights".into()),
            accent_controls,
            look,
        );
        let color = card(vec![theme_block.into(), accent_row], look);

        // Transparency and blur: temporarily locked OFF / Opaque while blur &
        // transparency are being reworked.
        let mut rows: Vec<Element<'a, Msg>> = Vec::with_capacity(4);
        let is_lume = hypr::is_lume_comp();
        if BLUR_TRANSPARENCY_LOCKED && !is_lume {
            rows.push(crate::widgets::slider_row_disabled(
                "Shell transparency",
                Some("Temporarily disabled while blur & transparency are being reworked".into()),
                "0%".to_string(),
                crate::widgets::slider_disabled(0.0..=50.0, 0.0, look),
                0.0,
                look,
            ));
            rows.push(crate::widgets::switch_row_disabled(
                "Blur",
                Some("Temporarily disabled while blur & transparency are being reworked".into()),
                false,
                Msg::Blur(false),
                look,
            ));
            rows.push(crate::widgets::switch_row_disabled(
                "Blur behind windows",
                Some("Temporarily disabled while blur & transparency are being reworked".into()),
                false,
                Msg::BlurWindows(false),
                look,
            ));
        } else {
            let opacity = store.f64("shell_opacity", f64::from(lume_ui::tokens::shell::OPACITY)).clamp(0.5, 1.0) as f32;
            let transparency = self.transparency.unwrap_or(((1.0 - opacity) * 100.0).round());
            let blur = store.bool("blur_enabled", is_lume);
            let level = self.blur_level.unwrap_or(store.i64("blur_intensity", 5).clamp(1, 10) as f32);
            if blur && !is_lume {
                let left_col = crate::widgets::slider_column(
                    "Shell transparency",
                    format!("{}%", transparency.round()),
                    slider(0.0..=50.0, transparency, 1.0, Msg::Transparency, Some(Msg::TransparencyDone), look),
                    "Opaque",
                    "50%",
                    look,
                );
                let right_col = crate::widgets::slider_column(
                    "Blur intensity",
                    format!("{}%", level.round() * 10.0),
                    slider(1.0..=10.0, level, 1.0, Msg::BlurLevel, Some(Msg::BlurLevelDone), look),
                    "Soft",
                    "Strong",
                    look,
                );
                rows.push(crate::widgets::slider_pair_row(left_col, right_col));
            } else {
                rows.push(slider_row(
                    "Shell transparency",
                    Some("Topbar, pills, popups, control center and launcher"),
                    format!("{}%", transparency.round()),
                    slider(0.0..=50.0, transparency, 1.0, Msg::Transparency, Some(Msg::TransparencyDone), look),
                    look,
                ));
            }
            // The Dock's exception: clearer than the rest of the shell, with a
            // lighter frost, as the owner's macOS reference (21/12).
            let dock_cfg = dock::DockConfig::from_store(store);
            let dock_transparency =
                self.dock_transparency.unwrap_or(((1.0 - dock_cfg.transparency) * 100.0).round());
            let dock_max = ((1.0 - dock::TRANSPARENCY_MIN) * 100.0).round();
            rows.push(slider_row(
                "Dock transparency",
                Some("The Dock's own, apart from the rest of the shell"),
                format!("{}%", dock_transparency.round()),
                slider(0.0..=dock_max, dock_transparency, 1.0, Msg::DockTransparency, Some(Msg::DockTransparencyDone), look),
                look,
            ));
            if blur {
                let dock_blur = self.dock_blur.unwrap_or(f32::from(dock_cfg.blur_strength));
                rows.push(slider_row(
                    "Dock blur",
                    Some("How much the Dock frosts what is behind it"),
                    format!("{}%", dock_blur.round() * 10.0),
                    slider(1.0..=f32::from(dock::BLUR_STRENGTH_MAX), dock_blur, 1.0, Msg::DockBlur, Some(Msg::DockBlurDone), look),
                    look,
                ));
            }
            // The popups' material (F70): the Control Center, the bar's popovers, the
            // notifications, the OSDs and the menus, as clear as the Dock, on a tint
            // lume-comp keeps readable whatever is behind.
            let popup_cfg = popup_glass::PopupGlassConfig::from_store(store);
            let popup_transparency = self
                .popup_transparency
                .unwrap_or(((1.0 - popup_cfg.transparency_or_default()) * 100.0).round());
            let popup_max = ((1.0 - popup_glass::TRANSPARENCY_MIN) * 100.0).round();
            rows.push(slider_row(
                "Popup transparency",
                Some(crate::widgets::said(
                    "Control Center, popovers, notifications, Spotlight, OSDs and menus",
                    "Control Center, popovers, notifications, search, OSDs and menus",
                )),
                format!("{}%", popup_transparency.round()),
                slider(
                    0.0..=popup_max,
                    popup_transparency,
                    1.0,
                    Msg::PopupTransparency,
                    Some(Msg::PopupTransparencyDone),
                    look,
                ),
                look,
            ));
            if blur {
                let popup_blur = self.popup_blur.unwrap_or(f32::from(popup_cfg.blur_strength));
                rows.push(slider_row(
                    "Popup blur",
                    Some("How much the popups frost what is behind them"),
                    format!("{}%", popup_blur.round() * 10.0),
                    slider(
                        1.0..=f32::from(popup_glass::BLUR_STRENGTH_MAX),
                        popup_blur,
                        1.0,
                        Msg::PopupBlur,
                        Some(Msg::PopupBlurDone),
                        look,
                    ),
                    look,
                ));
                // The Spotlight is of the popups' material, at their transparency, with a
                // stronger blur of its own: its list reads over a window full of text.
                let spotlight_blur =
                    self.spotlight_blur.unwrap_or(f32::from(popup_cfg.spotlight_blur_strength));
                rows.push(slider_row(
                    crate::widgets::said("Spotlight blur", "Search blur"),
                    Some(crate::widgets::said(
                        "How much the Spotlight frosts what is behind it",
                        "How much the search frosts what is behind it",
                    )),
                    format!("{}%", spotlight_blur.round() * 10.0),
                    slider(
                        1.0..=f32::from(popup_glass::BLUR_STRENGTH_MAX),
                        spotlight_blur,
                        1.0,
                        Msg::SpotlightBlur,
                        Some(Msg::SpotlightBlurDone),
                        look,
                    ),
                    look,
                ));
            }
            // The island's Liquid Glass (F73): a lens of lume-comp's, whose edge bends what is
            // behind; the clearer its card, the more it bends.
            let island_cfg = island_glass::IslandGlassConfig::from_store(store);
            let island_transparency =
                self.island_transparency.unwrap_or(((1.0 - island_cfg.transparency) * 100.0).round());
            let island_max = ((1.0 - island_glass::TRANSPARENCY_MIN) * 100.0).round();
            rows.push(slider_row(
                "Island transparency",
                Some(crate::widgets::said("The island's Liquid Glass: clearer bends more at its edge", "How much shows through the island")),
                format!("{}%", island_transparency.round()),
                slider(
                    0.0..=island_max,
                    island_transparency,
                    1.0,
                    Msg::IslandTransparency,
                    Some(Msg::IslandTransparencyDone),
                    look,
                ),
                look,
            ));
            if blur {
                let island_blur = self.island_blur.unwrap_or(f32::from(island_cfg.blur_strength));
                rows.push(slider_row(
                    "Island blur",
                    Some("How much the island frosts what is behind it"),
                    format!("{}%", island_blur.round() * 10.0),
                    slider(
                        1.0..=f32::from(island_glass::BLUR_STRENGTH_MAX),
                        island_blur,
                        1.0,
                        Msg::IslandBlur,
                        Some(Msg::IslandBlurDone),
                        look,
                    ),
                    look,
                ));
            }
            rows.push(switch_row(
                "Blur",
                Some("Frosts shell surfaces, menus, titlebars and the Settings sidebar".into()),
                blur,
                Msg::Blur,
                look,
            ));
            if blur && !is_lume {
                rows.push(switch_row(
                    "Blur behind windows",
                    Some("Translucent windows frost what is behind them; same intensity, more GPU".into()),
                    store.bool("blur_windows", false),
                    Msg::BlurWindows,
                    look,
                ));
            }
        }
        let transparency_card = card(rows, look);

        // Fonts.
        let ui_target = match store.str("ui_font", "") {
            "" => self.sys.ui_font.as_str(),
            f => f,
        };
        let text_px = ui_font_size_px(store);
        let text_size_header = widget::row::with_children(vec![
            crate::widgets::text::<Msg>("Text size", FONT_ROW, look.fg, Weight::Medium)
                .wrapping(Wrapping::None)
                .into(),
            crate::widgets::text::<Msg>(text_size_label(text_px), FONT_SUB, look.fg_subtle, Weight::Medium)
                .wrapping(Wrapping::None)
                .into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);
        let text_size_left = widget::column::with_children(vec![
            text_size_header.into(),
            crate::widgets::text::<Msg>(
                "Scales interface text across LumeOS apps",
                FONT_SUB,
                look.fg_subtle,
                Weight::Normal,
            )
            .into(),
        ])
        .spacing(if new { lume_ui::tokens::now().group.detail_gap } else { 2.0 });
        let preview_radius = if new { lume_ui::tokens::now().control.radius } else { RADIUS_TOOLBAR };
        let text_size_row = widget::row::with_children(vec![
            crate::widgets::words(widget::container(text_size_left).width(Length::Fill)),
            widget::container(lume_ui::told::of(|| "Text size".into(), slider(TEXT_SIZE_MIN..=TEXT_SIZE_MAX, text_px, TEXT_SIZE_STEP, Msg::TextSize, None, look)))
                .width(Length::Fixed(SLIDER_COMPACT_W))
                .into(),
        ])
        .spacing(14)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let preview_bg = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.04)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.035)
        };
        let preview_edge = look.card_edge;
        let (preview_bg, preview_line) = if new { (look.palette.control.fill, 0.0) } else { (preview_bg, 1.0) };
        let preview_strip = widget::container(
            widget::column::with_children(vec![
                lume_ui::text::headline("Headline — Quick brown fox")
                    .class(cosmic::style::Text::Color(look.fg))
                    .into(),
                lume_ui::text::body("Body — Interface labels, descriptions and controls scale together.")
                    .class(cosmic::style::Text::Color(look.fg))
                    .into(),
                lume_ui::text::caption("Caption — Secondary metadata, timestamps and helper text.")
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(4)
            .width(Length::Fill),
        )
        .padding([10, 12])
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(preview_bg)),
            border: Border { radius: preview_radius.into(), width: preview_line, color: preview_edge },
            ..Default::default()
        })));

        let fonts = card(
            vec![
                row("Interface", None, select(&self.sys.fonts, index_of(&self.sys.fonts, ui_target), Msg::UiFont, look), look),
                row("Monospace", None, select(&self.sys.fonts, index_of(&self.sys.fonts, &self.sys.mono_font), Msg::MonoFont, look), look),
                text_size_row.into(),
                preview_strip.into(),
            ],
            look,
        );

        // Icons and cursor.
        let icons = card(
            vec![
                row(
                    "Icon theme",
                    None,
                    select(&self.sys.icon_themes, index_of(&self.sys.icon_themes, &self.sys.icon_theme), Msg::IconTheme, look),
                    look,
                ),
                row(
                    "Cursor",
                    None,
                    select(&self.sys.cursor_themes, index_of(&self.sys.cursor_themes, &self.sys.cursor_theme), Msg::Cursor, look),
                    look,
                ),
                row(
                    "Cursor size",
                    None,
                    select(&self.cursor_sizes, CURSOR_SIZES.iter().position(|&s| s == self.sys.cursor_size), Msg::CursorSize, look),
                    look,
                ),
            ],
            look,
        );

        // Animations.
        let anim = [
            ("shell_animations", "Shell", "Bar, control center, launcher and popup transitions"),
            ("hypr_animations", "Windows & Compositor", "Window open, close, move and workspace transitions"),
            ("gtk_animations", "GTK apps", "In-app animations of GTK / GNOME programs"),
        ];
        // Its own card: 14 px margins, rows 12 apart (the divider in the gap).
        let rows = anim
            .into_iter()
            .map(|(key, title, sub)| switch_row(title, Some(sub.into()), store.bool(key, true), move |on| Msg::Animations(key, on), look))
            .collect();
        let animations = if new { card(rows, look) } else { crate::widgets::card_spaced(rows, 14.0, 12.0, look) };

        page(vec![
            crate::widgets::group_flush("Theme", color, look),
            crate::widgets::group_gap("Transparency", transparency_card, 8.0, look),
            crate::widgets::group_gap("Fonts", fonts, 8.0, look),
            crate::widgets::group_gap("Icons & Cursor", icons, 8.0, look),
            crate::widgets::group_gap("Animations", animations, 8.0, look),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

/// The two themes' wallpapers, twice as fine as they are shown. Today's
/// pictures have none.
fn walls() -> Task<Msg> {
    if !crate::widgets::nevoa() {
        return Task::none();
    }
    Task::future(async {
        Msg::Walls(tokio::task::spawn_blocking(|| mini::walls(640, 264)).await.unwrap_or_default())
    })
}

/// Visual Light/Dark theme thumbnail card matching `docs/settings-lume.html` `.theme-opt`.
fn theme_card<'a>(
    label: &'a str,
    dark_opt: bool,
    active: bool,
    walls: &[(String, Option<widget::image::Handle>); 2],
    pictures: &mini::Row,
    look: &Look,
) -> Element<'a, Msg> {
    if crate::widgets::nevoa() {
        let wall = walls[usize::from(dark_opt)].1.clone();
        let shown = pictures.desktop(wall, Look::new(dark_opt, look.accent), mini::Shows::Window, THEME_SCREEN, Length::Fill, THEME_H);
        let ink = if active { look.fg } else { look.fg_subtle };
        let col = widget::column::with_children(vec![
            crate::widgets::chosen(shown, active, lume_ui::tokens::now().control.radius, look),
            crate::widgets::styled::<Msg>(label, lume_ui::text::Style::Row, active, ink).into(),
        ])
        .spacing(8)
        .align_x(Alignment::Center)
        .width(Length::Fill);
        let card = widget::mouse_area(col).interaction(cosmic::iced::mouse::Interaction::Pointer).on_press(Msg::Dark(dark_opt));
        return lume_ui::told::chosen(active, card);
    }
    use cosmic::iced::gradient::Linear;
    let (bg_a, bg_b, win_bg, win_edge) = if dark_opt {
        (
            Color::from_rgb8(0x1B, 0x22, 0x34),
            Color::from_rgb8(0x0F, 0x13, 0x1C),
            Color::from_rgba(0.133, 0.149, 0.188, 0.96),
            Color::from_rgba(1.0, 1.0, 1.0, 0.14),
        )
    } else {
        (
            Color::from_rgb8(0xC6, 0xDC, 0xFF),
            Color::from_rgb8(0xE8, 0xEE, 0xF8),
            Color::from_rgba(1.0, 1.0, 1.0, 0.94),
            Color::from_rgba(0.0, 0.0, 0.0, 0.09),
        )
    };
    let mini_win = widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(win_bg)),
            border: Border { radius: 6.0.into(), width: 1.0, color: win_edge },
            shadow: cosmic::iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.22),
                offset: cosmic::iced::Vector::new(0.0, 3.0),
                blur_radius: 10.0,
            },
            ..Default::default()
        })));
    let border_col = if active { look.accent } else { look.card_edge };
    let thumb = widget::container(mini_win)
        .padding([18, 28, 16, 28])
        .width(Length::Fill)
        .height(92)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Gradient(cosmic::iced::Gradient::Linear(
                Linear::new(cosmic::iced::Degrees(145.0)).add_stop(0.0, bg_a).add_stop(1.0, bg_b),
            ))),
            border: Border { radius: 10.0.into(), width: 2.0, color: border_col },
            ..Default::default()
        })));
    let halo_col = if active { Color { a: 0.22, ..look.accent } } else { Color::TRANSPARENT };
    let framed = widget::container(thumb)
        .padding(2)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(halo_col)),
            border: Border { radius: 12.0.into(), ..Default::default() },
            ..Default::default()
        })));
    let ink = if active { look.fg } else { look.fg_subtle };
    let weight = if active { Weight::Semibold } else { Weight::Medium };
    let col = widget::column::with_children(vec![
        framed.into(),
        crate::widgets::text::<Msg>(label, 12.5, ink, weight).into(),
    ])
    .spacing(6)
    .align_x(Alignment::Center)
    .width(Length::Fill);
    let card = widget::mouse_area(col).interaction(cosmic::iced::mouse::Interaction::Pointer).on_press(Msg::Dark(dark_opt));
    lume_ui::told::chosen(active, card)
}

/// A round accent swatch (22 px) with an outer accent selection ring (matches `.swatch.active`).
fn swatch<'a>(hex: &'static str, current: bool, look: &Look) -> Element<'a, Msg> {
    let fill = parse_hex(hex).unwrap_or(Color::BLACK);
    if crate::widgets::nevoa() {
        let line = Border { radius: (SWATCH / 2.0).into(), width: 1.0, color: look.palette.control.line };
        let dot = crate::widgets::plain(widget::Space::new(), fill, line).width(SWATCH).height(SWATCH);
        let dot = widget::mouse_area(crate::widgets::chosen(dot, current, SWATCH / 2.0, look))
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(Msg::Accent(hex));
        return lume_ui::told::chosen(current, lume_ui::told::called(hex, dot));
    }
    let accent = look.accent;
    let dot = widget::container(widget::Space::new()).width(20).height(20).class(cosmic::style::Container::Custom(Box::new(
        move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                radius: 10.0.into(),
                width: 1.0,
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            },
            ..Default::default()
        },
    )));
    let ringed = widget::container(dot)
        .padding(2)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            border: Border {
                radius: 13.0.into(),
                width: if current { 2.0 } else { 0.0 },
                color: accent,
            },
            ..Default::default()
        })));
    let dot = widget::mouse_area(ringed).interaction(cosmic::iced::mouse::Interaction::Pointer).on_press(Msg::Accent(hex));
    lume_ui::told::chosen(current, lume_ui::told::called(hex, dot))
}

/// A dropdown of `options` (a placeholder dash while the list is empty).
fn select<'a>(options: &'a [String], selected: Option<usize>, on: fn(usize) -> Msg, look: &Look) -> Element<'a, Msg> {
    crate::widgets::select(options, selected, on, look)
}

fn slider_row<'a>(
    title: &'a str,
    subtitle: Option<&'a str>,
    value: String,
    slider: impl Into<Element<'a, Msg>>,
    look: &Look,
) -> Element<'a, Msg> {
    let foot = if crate::widgets::nevoa() { 0.0 } else { 4.0 };
    crate::widgets::slider_row(title, subtitle.map(Into::into), value, slider, foot, look)
}

fn ron_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn cosmic_config_dir() -> Option<std::path::PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(std::path::PathBuf::from(xdg).join("cosmic"));
    }
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config/cosmic"))
}

fn write_cosmic_entry(dir: &std::path::Path, key: &str, ron_value: &str) {
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join(key), format!("{ron_value}\n"));
    }
}

fn write_cosmic_cursor(theme: &str, size: u32) {
    let Some(base) = cosmic_config_dir() else { return };
    let theme_ron = if theme.trim().is_empty() {
        "None".to_string()
    } else {
        format!("Some({})", ron_quote(theme.trim()))
    };
    let size_ron = format!("Some({size})");
    for variant in ["com.system76.CosmicTheme.Dark/v1", "com.system76.CosmicTheme.Light/v1"] {
        write_cosmic_entry(&base.join(variant), "cursor_theme", &theme_ron);
    }
    write_cosmic_entry(&base.join("com.system76.CosmicComp/v1"), "cursor_size", &size_ron);
}

fn write_cosmic_icon_theme(theme: &str) {
    if theme.trim().is_empty() {
        return;
    }
    let Some(base) = cosmic_config_dir() else { return };
    let ron = ron_quote(theme.trim());
    for variant in ["com.system76.CosmicTheme.Dark/v1", "com.system76.CosmicTheme.Light/v1"] {
        write_cosmic_entry(&base.join(variant), "icon_theme", &ron);
    }
}

#[cfg(test)]
mod tests {
    use super::{InterfaceGSettings, parse_interface_gsettings, px_to_pt, ron_quote, text_size_label};

    mod dock_exception {
        use super::super::{Ctx, Page, dock, island_glass, popup_glass};
        use crate::look::Look;
        use cosmic::iced::Color;
        use lume_settings_core::store::Store;

        fn page_and_ctx(json: &str) -> (Page, Ctx, std::path::PathBuf) {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("lume-settings-appearance-dock-{nanos}"));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("settings.json");
            std::fs::write(&path, json).unwrap();
            let ctx = Ctx {
                store: Store::open(&path),
                look: Look::new(false, Color::from_rgb8(0x3E, 0x86, 0xBE)),
                goto: None,
                page_scroll: crate::pages::PageScroll::default(),
            };
            let (page, _) = Page::new(&ctx);
            (page, ctx, dir)
        }

        /// The Dock transparency slider (a transparency, in %) is written as the plate's opacity,
        /// never under the floor, and only when it changes.
        #[test]
        fn the_dock_transparency_is_written_as_an_opacity_with_its_floor() {
            let (mut page, mut ctx, dir) = page_and_ctx("{}");
            assert!(!page.write_dock_transparency(&mut ctx), "nothing let go, nothing written");
            page.dock_transparency = Some(67.0);
            assert!(page.write_dock_transparency(&mut ctx));
            assert_eq!(ctx.store.f64("dock_transparency", 0.0), 0.33);
            page.dock_transparency = Some(67.0);
            assert!(!page.write_dock_transparency(&mut ctx), "the same: not written again");
            page.dock_transparency = Some(100.0);
            assert!(page.write_dock_transparency(&mut ctx));
            assert_eq!(ctx.store.f64("dock_transparency", 0.0), (f64::from(dock::TRANSPARENCY_MIN) * 100.0).round() / 100.0);
            page.dock_transparency = Some(0.0);
            assert!(page.write_dock_transparency(&mut ctx));
            assert_eq!(ctx.store.f64("dock_transparency", 0.0), 1.0);
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// The Dock blur slider is written as one of the steps lume-comp has, only when it changes
        /// (and then Settings tells lume-comp).
        #[test]
        fn the_dock_blur_is_written_in_its_steps() {
            let (mut page, mut ctx, dir) = page_and_ctx("{}");
            page.dock_blur = Some(f32::from(dock::BLUR_STRENGTH_DEFAULT));
            assert!(!page.write_dock_blur(&mut ctx), "the default: nothing to write");
            page.dock_blur = Some(4.4);
            assert!(page.write_dock_blur(&mut ctx));
            assert_eq!(ctx.store.i64("dock_blur_strength", 0), 4);
            page.dock_blur = Some(99.0);
            assert!(page.write_dock_blur(&mut ctx));
            assert_eq!(ctx.store.i64("dock_blur_strength", 0), i64::from(dock::BLUR_STRENGTH_MAX));
            page.dock_blur = Some(-3.0);
            assert!(page.write_dock_blur(&mut ctx));
            assert_eq!(ctx.store.i64("dock_blur_strength", 0), 1);
            assert!(page.dock_blur.is_none(), "taken once written");
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// Without a choice the page shows the token's accent, and lume-comp is told it; a theme
        /// changed, or the page opened again, writes nothing.
        #[test]
        fn the_factory_accent_is_shown_and_never_written() {
            use super::super::{Msg, accent_hex};
            use serde_json::json;
            let (mut page, mut ctx, dir) = page_and_ctx("{}");
            for dark in [true, false] {
                assert_eq!(accent_hex(&ctx.store, dark), lume_tokens::accent(None, dark).hex());
                // The theme turned, the page opened again, and Enter on the
                // field as it is, whatever the case.
                assert_eq!(page.turn(dark, &mut ctx), lume_tokens::accent(None, dark).hex());
                assert_eq!((ctx.look.dark, ctx.look.accent), (dark, lume_ui::theme::accent(None, dark)));
                let _ = page.shown(&ctx);
                assert_eq!(page.hex, lume_tokens::accent(None, dark).hex());
                let _ = page.update(Msg::HexSubmit, &mut ctx);
                page.hex = page.hex.to_lowercase();
                let _ = page.update(Msg::HexSubmit, &mut ctx);
            }
            assert!(ctx.store.get("accent").is_none());
            ctx.set("accent", json!("#006ECE"));
            assert_eq!(accent_hex(&ctx.store, true), "#006ECE");
            // By hand, as every other program reads it.
            ctx.set("accent", json!("#0f8"));
            assert_eq!(accent_hex(&ctx.store, true), "#00FF88");
            ctx.set("accent", json!("#FF006ECE"));
            assert_eq!(accent_hex(&ctx.store, true), lume_tokens::accent(None, true).hex());
            ctx.set("accent", json!(""));
            assert_eq!(accent_hex(&ctx.store, true), lume_tokens::accent(None, true).hex());
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// Popup transparency (a transparency, in %) is written as the cards' OPACITY, the
        /// convention of `dock_transparency` and what lume-comp reads, never under the floor;
        /// without a choice it shows the token's, which is never written.
        #[test]
        fn the_popup_transparency_is_written_as_an_opacity_with_its_floor() {
            let (mut page, mut ctx, dir) = page_and_ctx("{}");
            assert!(!page.write_popup_transparency(&mut ctx), "nothing let go, nothing written");
            page.popup_transparency = Some((1.0 - popup_glass::TRANSPARENCY_DEFAULT) * 100.0);
            assert!(!page.write_popup_transparency(&mut ctx), "let go where it was: no choice");
            assert!(ctx.store.get("popup_transparency").is_none());
            page.popup_transparency = Some(67.0);
            assert!(page.write_popup_transparency(&mut ctx), "another than the token's: written");
            assert_eq!(ctx.store.f64("popup_transparency", 0.0), 0.33);
            page.popup_transparency = Some(67.0);
            assert!(!page.write_popup_transparency(&mut ctx), "the same: not written again");
            page.popup_transparency = Some(100.0);
            assert!(page.write_popup_transparency(&mut ctx));
            assert_eq!(ctx.store.f64("popup_transparency", 0.0), (f64::from(popup_glass::TRANSPARENCY_MIN) * 100.0).round() / 100.0);
            page.popup_transparency = Some(0.0);
            assert!(page.write_popup_transparency(&mut ctx));
            assert_eq!(ctx.store.f64("popup_transparency", 0.0), 1.0);
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// The island's (F73): an opacity with its floor, written when the key was missing too.
        #[test]
        fn the_island_glass_is_written_as_an_opacity_and_steps() {
            let (mut page, mut ctx, dir) = page_and_ctx("{}");
            assert!(!page.write_island_transparency(&mut ctx), "nothing let go, nothing written");
            page.island_transparency = Some((1.0 - island_glass::TRANSPARENCY_DEFAULT) * 100.0);
            assert!(!page.write_island_transparency(&mut ctx), "let go where it was: no choice");
            assert!(ctx.store.get(island_glass::TRANSPARENCY_KEY).is_none());
            page.island_transparency = Some(50.0);
            assert!(page.write_island_transparency(&mut ctx), "another than the token's: written");
            assert_eq!(ctx.store.f64(island_glass::TRANSPARENCY_KEY, 0.0), 0.5);
            page.island_transparency = Some(50.0);
            assert!(!page.write_island_transparency(&mut ctx), "the same: not written again");
            page.island_transparency = Some(100.0);
            assert!(page.write_island_transparency(&mut ctx));
            assert_eq!(ctx.store.f64(island_glass::TRANSPARENCY_KEY, 0.0), 0.2);
            page.island_blur = Some(f32::from(island_glass::BLUR_STRENGTH_DEFAULT));
            assert!(!page.write_island_blur(&mut ctx), "the default: nothing to write");
            page.island_blur = Some(2.4);
            assert!(page.write_island_blur(&mut ctx));
            assert_eq!(ctx.store.i64(island_glass::BLUR_KEY, 0), 2);
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// Spotlight blur: its own key, in the popups' steps, only when it changes; Popup blur
        /// stays as it was.
        #[test]
        fn the_spotlight_blur_is_written_in_its_steps() {
            let (mut page, mut ctx, dir) = page_and_ctx(r#"{"popup_blur_strength":3}"#);
            assert!(!page.write_spotlight_blur(&mut ctx), "nothing let go, nothing written");
            page.spotlight_blur = Some(f32::from(popup_glass::SPOTLIGHT_BLUR_STRENGTH_DEFAULT));
            assert!(!page.write_spotlight_blur(&mut ctx), "the default: nothing to write");
            assert!(ctx.store.get(popup_glass::SPOTLIGHT_BLUR_KEY).is_none());
            page.spotlight_blur = Some(8.6);
            assert!(page.write_spotlight_blur(&mut ctx));
            assert_eq!(ctx.store.i64("spotlight_blur_strength", 0), 9);
            page.spotlight_blur = Some(99.0);
            assert!(page.write_spotlight_blur(&mut ctx));
            assert_eq!(ctx.store.i64("spotlight_blur_strength", 0), i64::from(popup_glass::BLUR_STRENGTH_MAX));
            page.spotlight_blur = Some(-3.0);
            assert!(page.write_spotlight_blur(&mut ctx));
            assert_eq!(ctx.store.i64("spotlight_blur_strength", 0), 1);
            assert!(page.spotlight_blur.is_none(), "taken once written");
            assert_eq!(ctx.store.i64("popup_blur_strength", 0), 3, "the popups' untouched");
            assert!(ctx.store.get("spotlight_transparency").is_none(), "no transparency of its own");
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn the_popup_blur_is_written_in_its_steps() {
            let (mut page, mut ctx, dir) = page_and_ctx("{}");
            page.popup_blur = Some(f32::from(popup_glass::BLUR_STRENGTH_DEFAULT));
            assert!(!page.write_popup_blur(&mut ctx), "the default: nothing to write");
            page.popup_blur = Some(4.6);
            assert!(page.write_popup_blur(&mut ctx));
            assert_eq!(ctx.store.i64("popup_blur_strength", 0), 5);
            page.popup_blur = Some(99.0);
            assert!(page.write_popup_blur(&mut ctx));
            assert_eq!(ctx.store.i64("popup_blur_strength", 0), i64::from(popup_glass::BLUR_STRENGTH_MAX));
            assert!(page.popup_blur.is_none(), "taken once written");
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// The keys, their default and floor are the same in lume-shell-core (Settings, the
        /// seed) and lume-ui (the bar's palette), and lume-comp's.
        #[test]
        fn the_popup_keys_agree_with_the_palette() {
            use lume_ui::palette as p;
            assert_eq!(popup_glass::TRANSPARENCY_KEY, p::POPUP_TRANSPARENCY_KEY);
            assert_eq!(popup_glass::BLUR_KEY, p::POPUP_BLUR_KEY);
            assert_eq!(popup_glass::TRANSPARENCY_DEFAULT, p::POPUP_OPACITY_DEFAULT);
            assert_eq!(popup_glass::TRANSPARENCY_MIN, p::POPUP_OPACITY_MIN);
            assert_eq!(popup_glass::BLUR_STRENGTH_DEFAULT, p::POPUP_BLUR_DEFAULT);
            assert_eq!(popup_glass::BLUR_STRENGTH_MAX, p::POPUP_BLUR_MAX);
        }
    }

    #[test]
    fn parse_interface_gsettings_reads_all_fields_and_defaults() {
        let sample = "\
org.gnome.desktop.interface color-scheme 'prefer-dark'
org.gnome.desktop.interface cursor-size 24
org.gnome.desktop.interface cursor-theme 'MacTahoe-shadow'
org.gnome.desktop.interface font-name 'SF Pro Text 9.75'
org.gnome.desktop.interface icon-theme 'WhiteSur-yaru-dark'
org.gnome.desktop.interface monospace-font-name 'SF Mono 10'
org.gnome.desktop.wm.preferences theme 'ignored'
";
        let got = parse_interface_gsettings(sample);
        assert_eq!(
            got,
            InterfaceGSettings {
                dark: true,
                ui_font: "SF Pro Text".into(),
                mono_font: "SF Mono".into(),
                icon_theme: "WhiteSur-yaru-dark".into(),
                cursor_theme: "MacTahoe-shadow".into(),
                cursor_size: 24,
            }
        );

        let typed = "\
org.gnome.desktop.interface color-scheme 'prefer-light'
org.gnome.desktop.interface cursor-size uint32 48
org.gnome.desktop.interface font-name 'Inter'
";
        let got2 = parse_interface_gsettings(typed);
        assert!(!got2.dark);
        assert_eq!(got2.cursor_size, 48);
        assert_eq!(got2.ui_font, "Inter");

        assert_eq!(parse_interface_gsettings(""), InterfaceGSettings::default());
        assert_eq!(parse_interface_gsettings("").cursor_size, 24);
    }

    #[test]
    fn ron_quote_escapes_quotes_and_backslashes() {
        assert_eq!(ron_quote("MacTahoe-shadow"), "\"MacTahoe-shadow\"");
        assert_eq!(ron_quote("A\"B\\C"), "\"A\\\"B\\\\C\"");
    }

    #[test]
    fn text_size_pt_conversion_and_labels() {
        assert_eq!(px_to_pt(12.5), 9.375);
        assert_eq!(px_to_pt(13.0), 9.75);
        assert_eq!(px_to_pt(14.0), 10.5);
        assert_eq!(px_to_pt(16.0), 12.0);
        assert_eq!(format!("{}", px_to_pt(12.5)), "9.375");
        assert_eq!(format!("{}", px_to_pt(13.0)), "9.75");
        assert_eq!(format!("{}", px_to_pt(14.0)), "10.5");
        assert_eq!(format!("{}", px_to_pt(16.0)), "12");

        assert_eq!(text_size_label(13.0), "13 px (Default)");
        assert_eq!(text_size_label(12.5), "12.5 px (-4%)");
        assert_eq!(text_size_label(14.0), "14 px (+8%)");
        assert_eq!(text_size_label(12.0), "12 px (-8%)");
        assert_eq!(text_size_label(10.5), "10.5 px (-19%)");
        assert_eq!(text_size_label(18.0), "18 px (+38%)");
    }
}
