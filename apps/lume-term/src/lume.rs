// SPDX-License-Identifier: GPL-3.0-only
//! LumeOS Terminal preferences (`~/.config/lumeos/term.json`), surface
//! color derivation from the active terminal palette + live LumeOS accent,
//! crisp symbolic icons, and formatting helpers.

use std::path::{Path, PathBuf};

use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle};
use cosmic::iced::Color;
use cosmic::widget::icon::{self, Handle};
use serde::{Deserialize, Serialize};

pub const MIN_PADDING: u16 = 8;
pub const MAX_PADDING: u16 = 24;
pub const DEFAULT_PADDING: u16 = 14;

pub const MIN_OPACITY: u8 = 65;
pub const MAX_OPACITY: u8 = 100;
pub const DEFAULT_OPACITY: u8 = 100;

pub const HEADER_UNIFIED_H: f32 = 46.0;
pub const PANE_HEADER_H: f32 = 26.0;
pub const SIDEBAR_W: f32 = 220.0;
pub const STATUS_BAR_H: f32 = 24.0;

/// Solid opaque header/status background matching `hyprbars.lua`
/// (`rgba(16181eff)` dark, `rgba(f4f7fcff)` light) while blur & transparency
/// are temporarily locked OFF.
pub fn glass_bar_bg(is_dark: bool) -> Color {
    if is_dark {
        Color::from_rgba(0x16 as f32 / 255.0, 0x18 as f32 / 255.0, 0x1E as f32 / 255.0, 1.0)
    } else {
        Color::from_rgba(0xF4 as f32 / 255.0, 0xF7 as f32 / 255.0, 0xFC as f32 / 255.0, 1.0)
    }
}

/// Window title ink matching `hyprbars.lua` (`col.text`: 85% white/black).
pub fn title_bar_fg(is_dark: bool) -> Color {
    if is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.85)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.85)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChromeMode {
    #[default]
    Tabs,
    Minimal,
    Sidebar,
}

impl ChromeMode {
    pub const ALL: [ChromeMode; 3] = [ChromeMode::Tabs, ChromeMode::Minimal, ChromeMode::Sidebar];

    pub const fn label(self) -> &'static str {
        match self {
            ChromeMode::Tabs => "Tabs",
            ChromeMode::Minimal => "Minimal",
            ChromeMode::Sidebar => "Sidebar",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorKind {
    #[default]
    Bar,
    Block,
    Underline,
}

impl CursorKind {
    pub const ALL: [CursorKind; 3] = [CursorKind::Bar, CursorKind::Block, CursorKind::Underline];

    pub const fn label(self) -> &'static str {
        match self {
            CursorKind::Bar => "Bar",
            CursorKind::Block => "Block",
            CursorKind::Underline => "Underline",
        }
    }

    pub const fn to_alacritty(self) -> CursorStyle {
        let shape = match self {
            CursorKind::Bar => CursorShape::Beam,
            CursorKind::Block => CursorShape::Block,
            CursorKind::Underline => CursorShape::Underline,
        };
        CursorStyle { shape, blinking: true }
    }
}

/// Extra LumeOS Terminal preferences stored atomically in
/// `~/.config/lumeos/term.json` (independent of `com.system76.CosmicTerm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TermPrefs {
    pub chrome_mode: ChromeMode,
    pub padding: u16,
    pub opacity: u8,
    pub show_status_bar: bool,
    pub cursor_style: CursorKind,
}

impl Default for TermPrefs {
    fn default() -> Self {
        Self {
            chrome_mode: ChromeMode::Tabs,
            padding: DEFAULT_PADDING,
            opacity: DEFAULT_OPACITY,
            show_status_bar: true,
            cursor_style: CursorKind::Bar,
        }
    }
}

impl TermPrefs {
    pub fn sanitized(mut self) -> Self {
        self.padding = self.padding.clamp(MIN_PADDING, MAX_PADDING);
        self.opacity = self.opacity.clamp(MIN_OPACITY, MAX_OPACITY);
        self
    }

    pub fn opacity_ratio(self) -> f32 {
        f32::from(self.opacity.clamp(MIN_OPACITY, MAX_OPACITY)) / 100.0
    }

    pub fn load() -> Self {
        Self::load_from(&prefs_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str::<Self>(&raw).map(Self::sanitized).unwrap_or_default()
    }

    pub fn save(self) {
        if let Err(err) = self.save_to(&prefs_path()) {
            log::warn!("failed to save term.json: {err}");
        }
    }

    /// Atomic write (temp file in the same directory + rename) so concurrent
    /// reads never observe a truncated `term.json`.
    pub fn save_to(self, path: &Path) -> std::io::Result<()> {
        let clean = self.sanitized();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&clean).map_err(std::io::Error::other)?;
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, format!("{json}\n"))?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

pub fn prefs_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("lumeos").join("term.json")
}

/// Cohesive LumeOS chrome tokens derived from the active terminal palette
/// background/foreground + live LumeOS accent and opacity.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct TermChrome {
    pub is_dark: bool,
    pub bg: Color,
    pub chrome_bg: Color,
    pub sidebar_bg: Color,
    pub status_bg: Color,
    pub popover_bg: Color,
    pub fg: Color,
    pub fg_sec: Color,
    pub fg_ter: Color,
    pub edge: Color,
    pub div: Color,
    pub ctl: Color,
    pub ctl_hover: Color,
    pub tab_on: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub status_green: Color,
    pub status_blue: Color,
}

impl TermChrome {
    pub fn from_surface(bg_rgb: Color, fg_rgb: Color, alpha: f32, accent: Color) -> Self {
        let lum = 0.2126 * bg_rgb.r + 0.7152 * bg_rgb.g + 0.0722 * bg_rgb.b;
        let is_dark = lum < 0.5;
        let alpha = alpha.clamp(0.65, 1.0);
        let chrome_alpha = (alpha + 0.04).min(1.0);
        let status_alpha = (alpha + 0.02).min(1.0);
        let side_alpha = (alpha * 0.88).clamp(0.74, 0.96);

        let shift = |c: Color, target: Color, k: f32, a: f32| Color {
            r: c.r + (target.r - c.r) * k,
            g: c.g + (target.g - c.g) * k,
            b: c.b + (target.b - c.b) * k,
            a,
        };

        if is_dark {
            let ink = Color::from_rgb8(0xEC, 0xEF, 0xF6);
            let fg = Color { a: 1.0, ..fg_rgb };
            Self {
                is_dark,
                bg: Color { a: alpha, ..bg_rgb },
                chrome_bg: shift(bg_rgb, Color::WHITE, 0.028, chrome_alpha),
                sidebar_bg: shift(bg_rgb, Color::WHITE, 0.045, side_alpha),
                status_bg: shift(bg_rgb, Color::WHITE, 0.024, status_alpha),
                popover_bg: shift(bg_rgb, Color::WHITE, 0.032, 0.96),
                fg,
                fg_sec: Color { a: 0.66, ..ink },
                fg_ter: Color { a: 0.44, ..ink },
                // Pre-composited over surface bg at chrome_alpha so hairlines
                // never become transparent slits leaking dark backdrop/buffer.
                edge: shift(bg_rgb, Color::WHITE, 0.12, chrome_alpha),
                div: shift(bg_rgb, Color::WHITE, 0.08, chrome_alpha),
                ctl: Color::from_rgba(1.0, 1.0, 1.0, 0.065),
                ctl_hover: Color::from_rgba(1.0, 1.0, 1.0, 0.115),
                tab_on: Color::from_rgba(1.0, 1.0, 1.0, 0.105),
                accent,
                accent_soft: Color { a: 0.18, ..accent },
                status_green: Color::from_rgb8(0x5F, 0xD4, 0x8B),
                status_blue: Color::from_rgb8(0x64, 0xA8, 0xFF),
            }
        } else {
            let ink = Color::from_rgb8(0x18, 0x1C, 0x24);
            let slate = Color::from_rgb8(0x0F, 0x17, 0x2A);
            let fg = Color { a: 1.0, ..fg_rgb };
            Self {
                is_dark,
                bg: Color { a: alpha, ..bg_rgb },
                chrome_bg: shift(bg_rgb, slate, 0.035, chrome_alpha),
                sidebar_bg: shift(bg_rgb, slate, 0.050, side_alpha),
                status_bg: shift(bg_rgb, slate, 0.030, status_alpha),
                popover_bg: shift(bg_rgb, slate, 0.025, 0.97),
                fg,
                fg_sec: Color { a: 0.68, ..ink },
                fg_ter: Color { a: 0.45, ..ink },
                // Pre-composited over surface bg at chrome_alpha (e.g. soft #E3E7EF
                // on Lume Paper) so 1px hairlines never bleed through to black.
                edge: shift(bg_rgb, slate, 0.12, chrome_alpha),
                div: shift(bg_rgb, slate, 0.08, chrome_alpha),
                ctl: Color::from_rgba8(15, 23, 42, 0.055),
                ctl_hover: Color::from_rgba8(15, 23, 42, 0.10),
                tab_on: Color::from_rgba(1.0, 1.0, 1.0, 0.90),
                accent,
                accent_soft: Color { a: 0.13, ..accent },
                status_green: Color::from_rgb8(0x1A, 0x7F, 0x37),
                status_blue: Color::from_rgb8(0x09, 0x69, 0xDA),
            }
        }
    }
}

/// Replaces `$HOME` prefix with `~` for clean header, sidebar, and status-bar display.
pub fn shorten_home(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
        && let Some(rest) = raw.strip_prefix(&home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        if rest.starts_with('/') {
            return format!("~{rest}");
        }
    }
    raw.into_owned()
}

/// Returns the final path component (or `~` / `/`) for compact status pills.
pub fn dir_basename(path: &Path) -> String {
    let short = shorten_home(path);
    if short == "~" || short == "/" {
        return short;
    }
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(short)
}

/// Bespoke LumeOS symbolic SVG icons matching `docs/term-lume.html` stroke weight.
pub mod icons {
    use super::{Handle, icon};

    fn svg(bytes: &'static [u8]) -> Handle {
        let mut h = icon::from_svg_bytes(bytes);
        h.symbolic = true;
        h
    }

    pub fn add() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>"##)
    }

    pub fn split() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3"/><path d="M12 4v16"/></svg>"##)
    }

    pub fn split_h() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3"/><path d="M3 12h18"/></svg>"##)
    }

    pub fn more() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="#ffffff"><circle cx="5.5" cy="12" r="1.9"/><circle cx="12" cy="12" r="1.9"/><circle cx="18.5" cy="12" r="1.9"/></svg>"##)
    }

    pub fn maximize() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 4h5v5M9 20H4v-5M20 4l-6 6M4 20l6-6"/></svg>"##)
    }

    pub fn restore() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 10h6V4M10 14H4v6M20 4l-6 6M4 20l6-6"/></svg>"##)
    }

    pub fn find() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.6-3.6"/></svg>"##)
    }

    pub fn prefs() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09c-.66 0-1.25.4-1.51 1z"/></svg>"##)
    }

    /// Light and dark: a disc, half of it filled.
    pub fn half() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="8.5"/><path fill="currentColor" stroke="none" d="M12 3.5a8.5 8.5 0 0 0 0 17z"/></svg>"##)
    }

    pub fn close() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round"><path d="M6 6l12 12M18 6L6 18"/></svg>"##)
    }

    pub fn arrow_up() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5M6 11l6-6 6 6"/></svg>"##)
    }

    pub fn arrow_down() -> Handle {
        svg(br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M6 13l6 6 6-6"/></svg>"##)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prefs_are_opaque_and_tabs_mode() {
        let prefs = TermPrefs::default();
        assert_eq!(prefs.chrome_mode, ChromeMode::Tabs);
        assert_eq!(prefs.opacity, 100);
        assert_eq!(prefs.padding, DEFAULT_PADDING);
        assert!(prefs.show_status_bar);
    }

    #[test]
    fn term_prefs_roundtrip_and_clamp() {
        let dir = std::env::temp_dir().join(format!("lume-term-test-{}", std::process::id()));
        let path = dir.join("term.json");
        let prefs = TermPrefs {
            chrome_mode: ChromeMode::Sidebar,
            padding: 99,
            opacity: 10,
            show_status_bar: false,
            cursor_style: CursorKind::Underline,
        };
        prefs.save_to(&path).unwrap();
        let loaded = TermPrefs::load_from(&path);
        assert_eq!(loaded.chrome_mode, ChromeMode::Sidebar);
        assert_eq!(loaded.padding, MAX_PADDING);
        assert_eq!(loaded.opacity, MIN_OPACITY);
        assert!(!loaded.show_status_bar);
        assert_eq!(loaded.cursor_style, CursorKind::Underline);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chrome_adapts_dark_and_light() {
        let dark = TermChrome::from_surface(
            Color::from_rgb8(0x14, 0x16, 0x1D),
            Color::from_rgb8(0xEC, 0xEF, 0xF6),
            0.90,
            Color::from_rgb8(0x0A, 0x84, 0xFF),
        );
        assert!(dark.is_dark);
        assert!((dark.bg.a - 0.90).abs() < 1e-4);
        assert!((dark.div.a - dark.chrome_bg.a).abs() < 1e-4);
        assert!((dark.edge.a - dark.chrome_bg.a).abs() < 1e-4);

        let light = TermChrome::from_surface(
            Color::from_rgb8(0xF7, 0xF9, 0xFD),
            Color::from_rgb8(0x18, 0x1C, 0x24),
            0.95,
            Color::from_rgb8(0x00, 0x7A, 0xFF),
        );
        assert!(!light.is_dark);
        assert!((light.div.a - light.chrome_bg.a).abs() < 1e-4);
        assert!(light.div.r > 0.80 && light.div.g > 0.80 && light.div.b > 0.80);
    }

    #[test]
    fn dropping_terminal_clears_scrollback_even_when_term_arc_is_held() {
        use std::sync::Arc;

        use alacritty_terminal::{
            grid::Dimensions,
            term::{Config as TermConfig, color::Colors},
            tty::{Options, Shell},
            vte::ansi::Processor,
        };
        use cosmic::widget::{pane_grid, segmented_button};
        use cosmic_term::{Terminal, config::Config as AppConfig};
        use tokio::sync::mpsc;

        let mut tabs = segmented_button::SingleSelectModel::default();
        let entity = tabs.insert().id();
        let (_panes, pane) = pane_grid::State::new(tabs);
        let (tx, _rx) = mpsc::unbounded_channel();
        let term_config = TermConfig { scrolling_history: 2_000, ..Default::default() };
        let options = Options {
            shell: Some(Shell::new("/bin/sh".to_string(), vec!["-c".to_string(), "true".to_string()])),
            ..Default::default()
        };
        let app_config = AppConfig::default();

        let terminal = Terminal::new(
            pane,
            entity,
            tx,
            term_config,
            options,
            &app_config,
            Colors::default(),
            None,
            None,
        )
        .expect("spawn test terminal");

        // Fill scrollback history beyond the visible 24 rows.
        let mut parser: Processor = Processor::new();
        let payload = "scrollback-payload-line\r\n".repeat(500);
        parser.advance(&mut *terminal.term.lock(), payload.as_bytes());
        assert!(
            terminal.term.lock().grid().history_size() >= 400,
            "expected populated scrollback before drop"
        );

        // Hold an extra Arc to `Term` simulating a PTY reader thread still
        // blocked in `Pty::drop` on a child ignoring SIGHUP.
        let held_term = Arc::clone(&terminal.term);
        drop(terminal);

        // Teardown runs off the UI thread on the background cleanup worker so
        // closing a 100k-line tab never stalls a frame; wait briefly for it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while held_term.lock().grid().history_size() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            held_term.lock().grid().history_size(),
            0,
            "Terminal::drop must shrink scrolling_history to 0"
        );
    }
}
