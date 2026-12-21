// SPDX-License-Identifier: GPL-3.0-or-later
//! The dock's model: its apps (the pinned ones of settings.json
//! `dock_favorites`, then the running ones, one per window class), what a
//! click on one does, launching, pinning, and where each icon sits under the
//! pointer's magnifying glass. No drawing and no timers: the surface asks
//! for all of it while the dock is on screen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lume_settings_core::store::{self, Store};

use crate::hypr::{self, Client};
use crate::notifications::activate::clean_exec;
use crate::notifications::apps::{Entry, Index};
use crate::overview::lua_str;

/// settings.json: the pinned apps' keys, in the dock's order.
pub const FAVORITES: &str = "dock_favorites";

/// An app in the dock: its windows share a class.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    /// The class in lowercase: what groups windows and what is pinned.
    pub key: String,
    /// The class as Hyprland gives it (the key when nothing runs).
    pub class: String,
    pub name: String,
    pub entry: Option<Arc<Entry>>,
    /// In a fixed order, whatever the focus does.
    pub windows: Vec<Client>,
    pub pinned: bool,
}

impl App {
    pub fn running(&self) -> bool {
        !self.windows.is_empty()
    }

    /// Whether the focused window is one of its (a minimized one never is).
    pub fn focused(&self) -> bool {
        self.windows.iter().any(focused)
    }

    /// Its windows on their desktops, and the minimized ones.
    pub fn shown(&self) -> impl Iterator<Item = &Client> {
        self.windows.iter().filter(|w| !minimized(w))
    }

    pub fn minimized(&self) -> impl Iterator<Item = &Client> {
        self.windows.iter().filter(|w| minimized(w))
    }

    /// It runs, all its windows minimized.
    pub fn hidden(&self) -> bool {
        self.running() && self.shown().next().is_none()
    }
}

/// A minimized window's desktop: minimized windows live in
/// `special:min<N>` (crate::desks), N the desktop they came from.
pub fn home(w: &Client) -> Option<i32> {
    w.workspace.name.strip_prefix("special:min")?.parse().ok()
}

pub fn minimized(w: &Client) -> bool {
    home(w).is_some()
}

/// The window with the focus: a minimized one keeps its place in the focus
/// history (0 when it went away last) but never has it.
pub fn focused(w: &Client) -> bool {
    w.focus_history_id == 0 && !minimized(w)
}

/// Bounds and default for Dock window preview thumbnail height (logical px).
pub const PREVIEW_SIZE_MIN: f32 = 120.0;
pub const PREVIEW_SIZE_MAX: f32 = 400.0;
pub const PREVIEW_SIZE_DEFAULT: f32 = 240.0;

/// When `autohide_tiled_only` is enabled, which tiled-window condition hides the Dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutohideTiledRule {
    /// Hide when at least 1 window on the workspace is tiled.
    #[default]
    AtLeast1,
    /// Hide when at least 2 windows on the workspace are tiled.
    AtLeast2,
    /// Hide when at least 3 windows on the workspace are tiled.
    AtLeast3,
    /// Hide when at least 4 windows on the workspace are tiled.
    AtLeast4,
    /// Hide when every visible window on the workspace is tiled (and at least 1 exists).
    All,
}

impl AutohideTiledRule {
    pub const ALL: [Self; 5] = [Self::AtLeast1, Self::AtLeast2, Self::AtLeast3, Self::AtLeast4, Self::All];

    pub const LABELS: [&'static str; 5] = [
        "At least 1 tiled",
        "At least 2 tiled",
        "At least 3 tiled",
        "At least 4 tiled",
        "All tiled",
    ];

    pub fn from_key(s: &str) -> Self {
        match s {
            "at_least_2" | "2" => Self::AtLeast2,
            "at_least_3" | "3" => Self::AtLeast3,
            "at_least_4" | "4" => Self::AtLeast4,
            "all" => Self::All,
            _ => Self::AtLeast1,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::AtLeast1 => "at_least_1",
            Self::AtLeast2 => "at_least_2",
            Self::AtLeast3 => "at_least_3",
            Self::AtLeast4 => "at_least_4",
            Self::All => "all",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&r| r == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::AtLeast1)
    }

    /// Evaluates whether the Dock should hide given `tiled` and `total` visible windows
    /// on the active workspace. With 0 tiled windows (or 0 total windows), never hides.
    pub fn matches(self, tiled: usize, total: usize) -> bool {
        if tiled == 0 || total == 0 {
            return false;
        }
        match self {
            Self::AtLeast1 => tiled >= 1,
            Self::AtLeast2 => tiled >= 2,
            Self::AtLeast3 => tiled >= 3,
            Self::AtLeast4 => tiled >= 4,
            Self::All => tiled == total,
        }
    }
}

/// Which displays host the Dock in a multi-monitor setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DockDisplayMode {
    #[default]
    All,
    Primary,
    Active,
    Specific,
}

impl DockDisplayMode {
    pub const ALL: [Self; 4] = [Self::All, Self::Primary, Self::Active, Self::Specific];
    pub const LABELS: [&'static str; 4] = [
        "All Displays",
        "Primary Display Only",
        "Active Display (follows focus)",
        "Specific Display…",
    ];

    pub fn from_key(s: &str) -> Self {
        match s {
            "primary" => Self::Primary,
            "active" => Self::Active,
            "specific" => Self::Specific,
            _ => Self::All,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Primary => "primary",
            Self::Active => "active",
            Self::Specific => "specific",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&m| m == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::All)
    }
}

/// Edge where a monitor's Dock sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DockPosition {
    #[default]
    Bottom,
    Left,
    Right,
}

impl DockPosition {
    pub const ALL: [Self; 3] = [Self::Bottom, Self::Left, Self::Right];
    pub const LABELS: [&'static str; 3] = ["Bottom", "Left Sidebar", "Right Sidebar"];

    pub fn from_key(s: &str) -> Self {
        match s {
            "left" => Self::Left,
            "right" => Self::Right,
            _ => Self::Bottom,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// Resistance feel inside a split-edge Dock trigger zone on stacked monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EdgeBarrier {
    Off,
    Soft,
    #[default]
    Firm,
}

impl EdgeBarrier {
    pub const ALL: [Self; 3] = [Self::Firm, Self::Soft, Self::Off];
    pub const LABELS: [&'static str; 3] = [
        "Firm (recommended for stacked monitors)",
        "Soft (light friction)",
        "Off (dwell only)",
    ];

    pub fn from_key(s: &str) -> Self {
        match s {
            "off" => Self::Off,
            "soft" => Self::Soft,
            _ => Self::Firm,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Soft => "soft",
            Self::Firm => "firm",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&b| b == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Firm)
    }
}

/// Live Dock configuration read from `settings.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct DockConfig {
    pub enabled: bool,
    pub autohide: bool,
    pub autohide_tiled_only: bool,
    pub autohide_tiled_rule: AutohideTiledRule,
    pub icon_size: f32,
    pub magnify: bool,
    pub magnify_scale: f32,
    pub click_minimize: bool,
    pub preview_size: f32,
    /// Multi-monitor placement & shared bottom-edge zones.
    pub display_mode: DockDisplayMode,
    pub specific_display: String,
    pub primary_position: DockPosition,
    /// Automatically move the upper monitor's Dock to a vertical sidebar when
    /// another monitor is stacked directly below it.
    pub auto_sidebar_below: bool,
    /// Preferred side when `auto_sidebar_below` moves a bottom Dock to the side.
    pub auto_sidebar_side: DockPosition,
    /// Divide a stacked upper monitor's bottom edge into Dock trigger vs
    /// cursor pass-through zones.
    pub split_edge: bool,
    /// Left boundary (0..100%) of the inner zone along the bottom edge.
    pub edge_handle_a: f32,
    /// Right boundary (0..100%) of the inner zone along the bottom edge.
    pub edge_handle_b: f32,
    /// `true`: `[a..b]` summons the Dock and outside passes through;
    /// `false`: `[a..b]` passes through and outside summons the Dock.
    pub edge_dock_inside: bool,
    /// Dwell time (ms) inside a split-edge Dock zone before showing the Dock.
    pub edge_dwell_ms: u32,
    /// Edge resistance feel inside the Dock trigger zone.
    pub edge_barrier: EdgeBarrier,
    /// Show the built-in Launchpad (all-apps horizontal grid) icon in the Dock.
    pub show_launchpad: bool,
    /// How opaque the plate is: the Dock's exception to Shell transparency
    /// (Settings > Appearance, under it), clearer than the rest of the shell,
    /// as the owner's macOS reference (21/12).
    pub transparency: f32,
    /// How strong the glass behind the plate is, in the compositor's steps:
    /// weaker than the shell's, as that reference.
    pub blur_strength: u8,
}

/// The plate's opacity unless Settings says otherwise: the owner's macOS
/// reference, measured (21/12).
pub const TRANSPARENCY_DEFAULT: f32 = 0.335;
/// The clearest the plate gets: below this the icons float on nothing.
pub const TRANSPARENCY_MIN: f32 = 0.2;
/// The glass behind the plate unless Settings says otherwise (sigma 6.8 in
/// lume-comp), and the range Settings offers.
pub const BLUR_STRENGTH_DEFAULT: u8 = 2;
pub const BLUR_STRENGTH_MAX: u8 = 10;

impl Default for DockConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            autohide: true,
            autohide_tiled_only: false,
            autohide_tiled_rule: AutohideTiledRule::AtLeast1,
            icon_size: 48.0,
            magnify: true,
            magnify_scale: MAGNIFY,
            click_minimize: true,
            preview_size: PREVIEW_SIZE_DEFAULT,
            display_mode: DockDisplayMode::All,
            specific_display: String::new(),
            primary_position: DockPosition::Bottom,
            auto_sidebar_below: false,
            auto_sidebar_side: DockPosition::Left,
            split_edge: true,
            edge_handle_a: 30.0,
            edge_handle_b: 70.0,
            edge_dock_inside: true,
            edge_dwell_ms: 80,
            edge_barrier: EdgeBarrier::Soft,
            show_launchpad: true,
            transparency: TRANSPARENCY_DEFAULT,
            blur_strength: BLUR_STRENGTH_DEFAULT,
        }
    }
}

impl DockConfig {
    pub fn read() -> Self {
        Self::read_at(&store::default_path())
    }

    pub fn read_at(path: &Path) -> Self {
        let s = Store::open(path);
        Self::from_store(&s)
    }

    pub fn from_store(s: &Store) -> Self {
        let d = Self::default();
        let a = (s.f64("dock_edge_handle_a", f64::from(d.edge_handle_a)) as f32).clamp(0.0, 100.0);
        let b = (s.f64("dock_edge_handle_b", f64::from(d.edge_handle_b)) as f32).clamp(0.0, 100.0);
        let (edge_handle_a, edge_handle_b) = if a <= b { (a, b) } else { (b, a) };
        let auto_side = DockPosition::from_key(s.str("dock_auto_sidebar_side", "left"));
        Self {
            enabled: s.bool("dock_enabled", d.enabled),
            autohide: s.bool("dock_autohide", d.autohide),
            autohide_tiled_only: s.bool("dock_autohide_tiled_only", d.autohide_tiled_only),
            autohide_tiled_rule: AutohideTiledRule::from_key(
                s.str("dock_autohide_tiled_rule", d.autohide_tiled_rule.as_key()),
            ),
            icon_size: (s.f64("dock_icon_size", f64::from(d.icon_size)) as f32).clamp(36.0, 64.0),
            magnify: s.bool("dock_magnify", d.magnify),
            magnify_scale: (s.f64("dock_magnify_scale", f64::from(d.magnify_scale)) as f32).clamp(0.0, 1.0),
            click_minimize: s.bool("dock_click_minimize", d.click_minimize),
            preview_size: (s.f64("dock_preview_size", f64::from(d.preview_size)) as f32)
                .clamp(PREVIEW_SIZE_MIN, PREVIEW_SIZE_MAX),
            display_mode: DockDisplayMode::from_key(s.str("dock_display_mode", d.display_mode.as_key())),
            specific_display: s.str("dock_specific_display", "").to_string(),
            primary_position: DockPosition::from_key(s.str("dock_primary_position", d.primary_position.as_key())),
            auto_sidebar_below: s.bool("dock_auto_sidebar_below", d.auto_sidebar_below),
            auto_sidebar_side: if auto_side.is_vertical() { auto_side } else { DockPosition::Left },
            split_edge: s.bool("dock_split_edge", d.split_edge),
            edge_handle_a,
            edge_handle_b,
            edge_dock_inside: s.bool("dock_edge_dock_inside", d.edge_dock_inside),
            edge_dwell_ms: (s.f64("dock_edge_dwell_ms", f64::from(d.edge_dwell_ms)) as u32).clamp(30, 260),
            edge_barrier: EdgeBarrier::from_key(s.str("dock_edge_barrier", d.edge_barrier.as_key())),
            show_launchpad: s.bool("dock_show_launchpad", d.show_launchpad),
            transparency: (s.f64("dock_transparency", f64::from(d.transparency)) as f32).clamp(TRANSPARENCY_MIN, 1.0),
            blur_strength: s.i64("dock_blur_strength", i64::from(d.blur_strength)).clamp(1, i64::from(BLUR_STRENGTH_MAX)) as u8,
        }
    }
}

/// Horizontal overlap (logical px) required for a monitor directly below
/// another to take over its Dock (avoids corner-touch false positives).
const BELOW_MIN_OVERLAP: f32 = 40.0;
/// Vertical seam tolerance (logical px) between a monitor's bottom edge and
/// the top edge of a monitor directly below it (handles fractional scales).
const BELOW_SEAM_TOL: f32 = 16.0;

/// Returns the monitor positioned directly beneath `output`, if any.
///
/// When another monitor sits directly below `output`, `output`'s bottom edge
/// is a pass-through border rather than a physical stop edge, so the lower
/// monitor assumes the Dock for that vertical stack.
pub fn monitor_below<'a>(monitors: &'a [hypr::Monitor], output: &str) -> Option<&'a hypr::Monitor> {
    let m = monitors.iter().find(|m| m.name == output)?;
    let (mw, mh) = m.logical_size();
    let m_left = m.x as f32;
    let m_right = m_left + mw;
    let m_bottom = m.y as f32 + mh;

    monitors
        .iter()
        .filter(|other| other.name != m.name)
        .filter_map(|other| {
            let (ow, _) = other.logical_size();
            let o_left = other.x as f32;
            let o_right = o_left + ow;
            let o_top = other.y as f32;
            if (o_top - m_bottom).abs() > BELOW_SEAM_TOL {
                return None;
            }
            let overlap = m_right.min(o_right) - m_left.max(o_left);
            (overlap >= BELOW_MIN_OVERLAP).then_some((overlap, other))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, other)| other)
}

/// Outputs eligible to host a Dock surface: every monitor without another
/// monitor positioned directly beneath it.
pub fn dock_outputs(monitors: &[hypr::Monitor]) -> Vec<String> {
    monitors
        .iter()
        .filter(|m| monitor_below(monitors, &m.name).is_none())
        .map(|m| m.name.clone())
        .collect()
}

/// Resolves which monitor is considered primary: the monitor anchored at
/// `(0, 0)`, or the highest-area monitor, falling back to the first monitor.
pub fn primary_monitor_name(monitors: &[hypr::Monitor]) -> Option<&str> {
    monitors
        .iter()
        .find(|m| m.x == 0 && m.y == 0)
        .or_else(|| {
            monitors.iter().max_by(|a, b| {
                let (aw, ah) = a.logical_size();
                let (bw, bh) = b.logical_size();
                (aw * ah).total_cmp(&(bw * bh))
            })
        })
        .or_else(|| monitors.first())
        .map(|m| m.name.as_str())
}

/// Effective edge position for `output`'s Dock given the live monitor topology
/// and user preferences.
pub fn dock_position_for(cfg: &DockConfig, monitors: &[hypr::Monitor], output: &str) -> DockPosition {
    let is_primary = primary_monitor_name(monitors) == Some(output);
    let has_below = monitor_below(monitors, output).is_some();

    if is_primary {
        if cfg.primary_position.is_vertical() {
            return cfg.primary_position;
        }
        if cfg.auto_sidebar_below && has_below {
            return if cfg.auto_sidebar_side.is_vertical() {
                cfg.auto_sidebar_side
            } else {
                DockPosition::Left
            };
        }
        DockPosition::Bottom
    } else if cfg.auto_sidebar_below && has_below {
        if cfg.auto_sidebar_side.is_vertical() {
            cfg.auto_sidebar_side
        } else {
            DockPosition::Left
        }
    } else {
        DockPosition::Bottom
    }
}

/// Outputs that should host a Dock surface given `cfg`, the live `monitors`,
/// and the currently focused output name.
pub fn dock_outputs_for_config(
    cfg: &DockConfig,
    monitors: &[hypr::Monitor],
    focused_output: Option<&str>,
) -> Vec<String> {
    if !cfg.enabled || monitors.is_empty() {
        return Vec::new();
    }
    match cfg.display_mode {
        DockDisplayMode::All => monitors.iter().map(|m| m.name.clone()).collect(),
        DockDisplayMode::Primary => primary_monitor_name(monitors)
            .map(|n| vec![n.to_string()])
            .unwrap_or_default(),
        DockDisplayMode::Active => focused_output
            .and_then(|name| monitors.iter().find(|m| m.name == name))
            .or_else(|| monitors.iter().find(|m| m.focused))
            .or_else(|| monitors.first())
            .map(|m| vec![m.name.clone()])
            .unwrap_or_default(),
        DockDisplayMode::Specific => {
            if !cfg.specific_display.is_empty()
                && monitors.iter().any(|m| m.name == cfg.specific_display)
            {
                vec![cfg.specific_display.clone()]
            } else {
                primary_monitor_name(monitors)
                    .map(|n| vec![n.to_string()])
                    .unwrap_or_default()
            }
        }
    }
}

/// Active trigger spans `(start_px, end_px)` along a bottom-edge Dock's
/// monitor width (`logical_width`). On a monitor with another display stacked
/// beneath it and `cfg.split_edge == true`, only the blue Dock zone(s) receive
/// pointer hits; the rest of the edge stays empty so the cursor crosses freely.
pub fn dock_trigger_spans(
    cfg: &DockConfig,
    monitors: &[hypr::Monitor],
    output: &str,
    logical_width: f32,
) -> Vec<(f32, f32)> {
    let w = logical_width.max(0.0);
    if w <= 0.0 {
        return Vec::new();
    }
    if dock_position_for(cfg, monitors, output).is_vertical() {
        return vec![(0.0, w)];
    }
    if !cfg.split_edge || monitor_below(monitors, output).is_none() {
        return vec![(0.0, w)];
    }
    let a = (cfg.edge_handle_a.min(cfg.edge_handle_b).clamp(0.0, 100.0) / 100.0) * w;
    let b = (cfg.edge_handle_a.max(cfg.edge_handle_b).clamp(0.0, 100.0) / 100.0) * w;
    let mut spans = Vec::with_capacity(2);
    if cfg.edge_dock_inside {
        if b - a >= 4.0 {
            spans.push((a, b));
        }
    } else {
        if a >= 4.0 {
            spans.push((0.0, a));
        }
        if w - b >= 4.0 {
            spans.push((b, w));
        }
    }
    spans
}

/// Resolves which monitor should host the Dock for `output`, walking down any
/// vertical stack until reaching the bottom-most monitor.
pub fn dock_output_for<'a>(monitors: &'a [hypr::Monitor], output: &str) -> Option<&'a str> {
    if output.is_empty() {
        return None;
    }
    let mut current = monitors.iter().find(|m| m.name == output)?.name.as_str();
    for _ in 0..monitors.len() {
        match monitor_below(monitors, current) {
            Some(below) => current = below.name.as_str(),
            None => break,
        }
    }
    Some(current)
}

/// Whether the Dock should auto-hide on `output` given the live Hyprland state.
pub fn should_autohide(cfg: &DockConfig, st: &hypr::State, output: &str) -> bool {
    if !cfg.autohide {
        return false;
    }
    if !cfg.autohide_tiled_only {
        return true;
    }
    let Some(ws_id) = st
        .monitors
        .iter()
        .find(|m| m.name == output)
        .or_else(|| st.monitors.iter().find(|m| m.focused))
        .map(|m| m.active_workspace.id)
        .filter(|&id| id > 0)
    else {
        return false;
    };
    let mut total = 0usize;
    let mut tiled = 0usize;
    for c in &st.clients {
        if c.mapped && !c.hidden && !minimized(c) && c.workspace.id == ws_id {
            total += 1;
            if !c.floating {
                tiled += 1;
            }
        }
    }
    cfg.autohide_tiled_rule.matches(tiled, total)
}

/// [`should_autohide`], and in the "only when windows are tiled" mode also
/// when a window is in the Dock's way (`dock`: its plate on `output`, x, y,
/// width, height in the output's logical px): one maximized or full screen,
/// a tile reaching the edge, a floating one over the plate. The Dock gets out
/// of its way, and comes back when it is gone (Gabriel, 21/12: "quando eu
/// tenho uma tela maximizada assim a dock deve minimizar").
pub fn should_autohide_over(cfg: &DockConfig, st: &hypr::State, output: &str, dock: [f32; 4]) -> bool {
    should_autohide(cfg, st, output) || (cfg.autohide && cfg.autohide_tiled_only && window_over(st, output, dock))
}

/// Whether a window shown on `output` (on that monitor, its active desktop,
/// not minimized) overlaps `rect` (x, y, width, height in the output's logical
/// px). Windows come in the layout's logical px, the monitor's origin
/// included. Each monitor numbers its own desktops from 1: a window of another
/// monitor is not in the way, whatever its desktop's number or its box (R-F57,
/// review 3.2: two monitors mirrored, or one reaching over the other's edge).
pub fn window_over(st: &hypr::State, output: &str, rect: [f32; 4]) -> bool {
    let Some(m) = st.monitors.iter().find(|m| m.name == output) else { return false };
    let ws = m.active_workspace.id;
    if ws <= 0 || rect[2] <= 0.0 || rect[3] <= 0.0 {
        return false;
    }
    let [rx, ry, rw, rh] = rect;
    st.clients.iter().any(|c| {
        if !c.mapped || c.hidden || minimized(c) || c.monitor != m.id || c.workspace.id != ws {
            return false;
        }
        let x = (c.at[0] - m.x) as f32;
        let y = (c.at[1] - m.y) as f32;
        let (w, h) = (c.size[0] as f32, c.size[1] as f32);
        w > 0.0 && h > 0.0 && x < rx + rw && x + w > rx && y < ry + rh && y + h > ry
    })
}

/// What a click on an app does.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    Launch,
    /// Bring this window forward: its address and workspace name.
    Raise(String, String),
    /// Minimize this already-focused window (address, workspace id).
    Minimize(String, i32),
    Nothing,
}

pub fn app_key(class: &str) -> String {
    class.to_lowercase()
}

/// The dock's apps: the pinned ones in their order, then the running ones in
/// the order they appeared. `order` keeps that order between calls (Hyprland
/// lists windows by stacking, which changes with the focus).
pub fn apps(clients: &[Client], favorites: &[String], order: &mut Vec<String>, index: &Index) -> Vec<App> {
    let live: Vec<&Client> = clients.iter().filter(|c| c.mapped && !c.class.is_empty()).collect();
    order.retain(|k| live.iter().any(|c| app_key(&c.class) == *k));
    for c in &live {
        let key = app_key(&c.class);
        if !order.contains(&key) {
            order.push(key);
        }
    }
    let app = |key: &String, pinned: bool| {
        let mut windows: Vec<Client> = live.iter().filter(|c| app_key(&c.class) == *key).map(|c| (*c).clone()).collect();
        windows.sort_by(|a, b| a.address.cmp(&b.address));
        let class = windows.first().map_or_else(|| key.clone(), |c| c.class.clone());
        let entry = index.for_class(&class);
        let name = name_of(&class, entry.as_deref(), &windows);
        App { key: key.clone(), class, name, entry, windows, pinned }
    };
    let running = order.iter().filter(|k| !favorites.contains(k));
    favorites.iter().map(|k| app(k, true)).chain(running.map(|k| app(k, false))).collect()
}

/// The entry's name; a browser's web app without one by its window's title;
/// else the class's last part, made readable.
fn name_of(class: &str, entry: Option<&Entry>, windows: &[Client]) -> String {
    if let Some(e) = entry.filter(|e| !e.name.is_empty()) {
        return e.name.clone();
    }
    let lower = class.to_lowercase();
    if (lower.starts_with("brave-") || lower.starts_with("chrome-"))
        && let Some(title) = windows.first().map(|w| w.title.trim()).filter(|t| !t.is_empty())
    {
        return title.to_string();
    }
    let last = lower.rsplit('.').next().unwrap_or(&lower);
    let words: Vec<String> = last
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        })
        .collect();
    if words.is_empty() { class.to_string() } else { words.join(" ") }
}

/// A click: launch what does not run, bring the app's last used window
/// forward, or — when already focused — minimize it (when `click_minimize`
/// is enabled) or cycle to its next window.
pub fn click(app: &App) -> Click {
    click_with(app, true)
}

pub fn click_with(app: &App, click_minimize: bool) -> Click {
    let raise = |w: &Client| Click::Raise(w.address.clone(), w.workspace.name.clone());
    if app.windows.is_empty() {
        return Click::Launch;
    }
    match app.windows.iter().position(focused) {
        Some(at) if click_minimize => {
            let w = &app.windows[at];
            if w.workspace.id > 0 {
                Click::Minimize(w.address.clone(), w.workspace.id)
            } else {
                Click::Nothing
            }
        }
        Some(_) if app.windows.len() == 1 => Click::Nothing,
        Some(at) => raise(&app.windows[(at + 1) % app.windows.len()]),
        None => app.windows.iter().min_by_key(|w| w.focus_history_id).map_or(Click::Nothing, raise),
    }
}

/// Synthetic key for the built-in Launchpad tile pinned at the start of the Dock.
pub const LAUNCHPAD_KEY: &str = "org.lumeos.launchpad";

/// Returns the synthetic Launchpad Dock entry.
pub fn launchpad_app() -> App {
    App {
        key: LAUNCHPAD_KEY.into(),
        class: "org.lumeos.Launchpad".into(),
        name: "Launchpad".into(),
        entry: None,
        windows: Vec::new(),
        pinned: true,
    }
}

/// The places at the dock's end, after a separator (the owner's macOS
/// reference, 21/12): the downloads folder and the trash, opened in
/// lume-files. Their class is the themed icon they are drawn with.
pub const DOWNLOADS_KEY: &str = "org.lumeos.dock.downloads";
pub const TRASH_KEY: &str = "org.lumeos.dock.trash";

pub fn is_place(key: &str) -> bool {
    key == DOWNLOADS_KEY || key == TRASH_KEY
}

/// Downloads and the trash (its icon full when it has something).
pub fn places(trash_full: bool) -> Vec<App> {
    let place = |key: &str, icon: &str, name: &str| App {
        key: key.into(),
        class: icon.into(),
        name: name.into(),
        entry: None,
        windows: Vec::new(),
        pinned: false,
    };
    vec![
        place(DOWNLOADS_KEY, "folder-download", "Downloads"),
        place(TRASH_KEY, if trash_full { "user-trash-full" } else { "user-trash" }, "Trash"),
    ]
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(var: &str, under_home: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home_dir().join(under_home))
}

/// Whether the user's trash has anything in it.
pub fn trash_full() -> bool {
    xdg("XDG_DATA_HOME", ".local/share").join("Trash/files").read_dir().is_ok_and(|mut d| d.next().is_some())
}

/// The downloads folder (`XDG_DOWNLOAD_DIR` in user-dirs.dirs, else ~/Downloads).
pub fn downloads_dir() -> PathBuf {
    let dirs = std::fs::read_to_string(xdg("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs")).unwrap_or_default();
    downloads_in(&dirs, &home_dir())
}

fn downloads_in(user_dirs: &str, home: &Path) -> PathBuf {
    user_dirs
        .lines()
        .filter_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))
        .map(|v| v.trim().trim_matches('"'))
        .filter(|v| !v.is_empty())
        .map(|v| match v.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(v),
        })
        .find(|p| p.is_absolute() && p != home)
        .unwrap_or_else(|| home.join("Downloads"))
}

/// A word for `sh -c`, as it is.
fn sh_word(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Starts the app (again: a new window, for the apps that open one). Through
/// Hyprland: a child of the bar's would end with the bar's service.
pub async fn launch(app: &App) {
    if app.key == LAUNCHPAD_KEY {
        crate::shell::toggle_launchpad();
        return;
    }
    let command = match &app.entry {
        _ if app.key == DOWNLOADS_KEY => format!("lume-files {}", sh_word(&downloads_dir().to_string_lossy())),
        _ if app.key == TRASH_KEY => "lume-files trash:///".to_string(),
        Some(e) => clean_exec(&e.exec),
        None => app.key.clone(),
    };
    if !command.trim().is_empty() {
        if hypr::is_lume_comp() {
            crate::detached::launch("sh", ["-c", command.as_str()]);
        } else {
            hypr::dispatch(&format!("hl.dsp.exec_cmd({})", lua_str(&command))).await;
        }
    }
}

/// The pinned apps' keys now.
pub fn favorites() -> Vec<String> {
    favorites_at(&store::default_path())
}

fn favorites_at(path: &Path) -> Vec<String> {
    // Once each: the icons' places index this list.
    let mut keys: Vec<String> = Vec::new();
    for key in Store::open(path).strings(FAVORITES) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// Saves the pinned apps (that key alone; the rest of the file stays).
pub fn save_favorites(keys: &[String]) -> Result<(), store::Error> {
    save_favorites_at(&store::default_path(), keys)
}

fn save_favorites_at(path: &Path, keys: &[String]) -> Result<(), store::Error> {
    Store::open(path).write_with(|m| {
        m.insert(FAVORITES.to_string(), keys.to_vec().into());
    })
}

// ---- where the icons sit ----

pub const GAP: f32 = 13.0;
pub const PAD_X: f32 = 12.0;
/// The room the separator takes, its line in the middle. With GAP, a third
/// of an icon between two and three quarters across a separator: the owner's
/// macOS reference (21/12).
pub const SEPARATOR: f32 = 15.0;
// The owner's pick, "macOS" in docs/laboratorio-de-animacoes.html.
/// How far the magnifying glass reaches on each side, from the pointer to an
/// icon's centre, in icons (one and a gap): the owner's macOS reference,
/// 21/12, where the icons one, two and three away from the one under the
/// pointer grow 0.89, 0.5 and about 0.06 of what it grows.
const REACH: f32 = 3.75;
/// How much the icon under the pointer grows: a little, to 1.25 of itself (the owner, 21/12:
/// "o aumento é pequeno").
pub const MAGNIFY: f32 = 0.25;
/// The plate's depth at rest is an icon and the room above it ...
pub const PLATE_PAD_TOP: f32 = 12.0;
/// ... and below it, for the running dots: the owner's macOS reference (21/12).
pub const PLATE_DOT_ROOM: f32 = 12.0;

/// The plate's depth at rest for icons of `icon`.
pub fn plate_depth(icon: f32) -> f32 {
    PLATE_PAD_TOP + icon + PLATE_DOT_ROOM
}
/// The narrowest the glass makes a gap between two icons, ...
const GAP_MIN: f32 = 2.0;
/// ... the room across the separator (its line in the middle), ...
const SEPARATOR_MIN: f32 = 9.0;
/// ... and between an icon at an end and the plate's edge.
const PAD_MIN: f32 = 4.0;

/// One icon: its left edge and its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    pub x: f32,
    pub size: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    /// The plate's left edge and width.
    pub x: f32,
    pub width: f32,
    /// The plate's depth from the screen's edge (its height at the bottom):
    /// [`plate_depth`] at rest, as much deeper as it is wider under the
    /// pointer (the owner, 21/12: it grows "na vertical e horizontal na mesma
    /// proporção"), from the edge it sits on.
    pub depth: f32,
    /// An icon's size away from the pointer.
    pub icon: f32,
    pub slots: Vec<Slot>,
    /// The separators' lines, one between two groups of icons (the pinned
    /// apps, the others, the places).
    pub separators: Vec<f32>,
}

/// How open the magnifying glass is over each icon (0 to 1), the pointer at `x`.
pub fn glass(pinned: usize, others: usize, room: f32, icon: f32, x: f32) -> Vec<f32> {
    glass_groups(&[pinned, others], room, icon, x)
}

/// [`glass`] over icons in groups ([`layout_groups`]).
pub fn glass_groups(groups: &[usize], room: f32, icon: f32, x: f32) -> Vec<f32> {
    glass_over(&layout_groups(groups, room, icon, MAGNIFY, 1.0, None), x)
}

/// [`glass`] over the icons of a flat layout.
fn glass_over(flat: &Layout, x: f32) -> Vec<f32> {
    let reach = REACH * (flat.icon + GAP);
    let bell = |s: &Slot| {
        let d = (x - (s.x + s.size / 2.0)).abs() / reach;
        if d < 1.0 { 0.5 * (1.0 + (std::f32::consts::PI * d).cos()) } else { 0.0 }
    };
    flat.slots.iter().map(bell).collect()
}

/// `pinned` and `others` icons centred in `room`. `glass` is how far the
/// pointer is on the dock (0 to 1, on its way in or out) and how open the
/// magnifying glass is over each icon ([`glass`], or on its way there).
///
/// The plate has two sizes (the owner, 21/12: "the first hover widens it,
/// then it does not change until the hover goes"): at rest, and with the
/// pointer on the dock, larger about its centre and from the edge it sits on,
/// as much deeper as it is wider (the owner, later on 21/12: "aumenta na
/// vertical e horizontal na mesma proporção"), enough for the largest icon to
/// keep the room above it ([`PLATE_PAD_TOP`]) and for what the glass grows at
/// most along the middle of the dock ([`hover_room`]), whichever is more
/// ([`Layout::depth`]). Coming and going it passes from one to the other; while
/// the pointer is on the dock it does not change at all, wherever the pointer
/// is, the ends too. Only the icons fit
/// themselves in it: they grow upwards from where they rest, and where two
/// grown ones would come closer than [`GAP_MIN`] they are moved apart, as
/// little as that takes and inside the plate ([`spread`]); an icon with room
/// to spare does not move. Before, the plate was as wide as what the glass
/// grew right there, so it changed under the pointer near the ends, and what
/// grew on the pointer's left pushed every icon away from it back and forth.
pub fn layout(pinned: usize, others: usize, room: f32, icon: f32, glass: Option<(f32, &[f32])>) -> Layout {
    layout_with(pinned, others, room, icon, MAGNIFY, 1.0, glass)
}

/// [`layout`] for a display of `px` pixels per logical one. With no icon
/// grown everything is on whole pixels, so nothing moves when the dock comes
/// to rest; the plate stays on whole pixels on the pointer's way in and out.
pub fn layout_with(
    pinned: usize,
    others: usize,
    room: f32,
    icon: f32,
    magnify: f32,
    px: f32,
    glass: Option<(f32, &[f32])>,
) -> Layout {
    layout_groups(&[pinned, others], room, icon, magnify, px, glass)
}

/// [`layout_with`] for icons in groups, in order, with a separator between
/// two groups that have icons: the pinned apps, the others, the places.
pub fn layout_groups(
    groups: &[usize],
    room: f32,
    icon: f32,
    magnify: f32,
    px: f32,
    glass: Option<(f32, &[f32])>,
) -> Layout {
    let n: usize = groups.iter().sum();
    if n == 0 {
        return Layout::default();
    }
    // The icons a separator comes before.
    let mut breaks: Vec<usize> = Vec::new();
    let mut seen = 0;
    for &g in groups.iter().filter(|&&g| g > 0) {
        if seen > 0 {
            breaks.push(seen);
        }
        seen += g;
    }
    let seps = breaks.len() as f32;
    let fixed = PAD_X * 2.0 + GAP * (n - 1) as f32 + SEPARATOR * seps;
    // Too many apps for the screen: smaller icons.
    let rest_depth = plate_depth(icon);
    let icon = icon.min(((room - 32.0 - fixed) / n as f32).floor()).max(16.0);
    let magnify = magnify.max(0.0);
    let whole = |x: f32| (x * px).round() / px;
    let width = fixed + icon * n as f32;
    let left = whole((room - width) / 2.0);

    let base = |i: usize| {
        whole(left + PAD_X + i as f32 * (icon + GAP) + SEPARATOR * breaks.iter().filter(|&&b| b <= i).count() as f32)
    };
    let rest: Vec<f32> = (0..n).map(|i| base(i) + icon / 2.0).collect();
    let (on, open) = glass.unwrap_or((0.0, &[]));
    // Never wider than the room, in whole pixels on each side (a full dock:
    // the icons have the less to grow into).
    let on = on.clamp(0.0, 1.0);
    let wider = if on > 0.0 { hover_wider(n, width, room, icon, rest_depth, magnify, px) * on } else { 0.0 };
    // As much deeper as it is wider: the icons grow inside it.
    let depth = rest_depth * (width + wider) / width;
    let tallest = depth - PLATE_PAD_TOP - PLATE_DOT_ROOM;
    let grow: Vec<f32> =
        (0..n).map(|i| icon * magnify * open.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0)).collect();
    // All the room there is to grow into, the plate as it is now.
    let slack = (GAP - GAP_MIN) * (n - 1) as f32
        + (SEPARATOR - SEPARATOR_MIN) * seps
        + (PAD_X - PAD_MIN) * 2.0
        + wider;
    let total: f32 = grow.iter().sum();
    // More than that (only half way in or out): every icon a little less.
    let fit = if total > slack { slack / total } else { 1.0 };
    let sizes: Vec<f32> = grow.iter().map(|g| (icon + g * fit).min(tallest.max(icon))).collect();
    let gaps: Vec<f32> =
        (1..n).map(|i| GAP_MIN + if breaks.contains(&i) { SEPARATOR_MIN } else { 0.0 }).collect();
    let (x, width) = (left - wider / 2.0, width + wider);
    let centres = spread(&rest, &sizes, &gaps, (x + PAD_MIN, x + width - PAD_MIN));
    let slots: Vec<Slot> = centres.iter().zip(&sizes).map(|(c, s)| Slot { x: c - s / 2.0, size: *s }).collect();
    // A separator's line keeps to the middle of the room between its icons.
    let separators = breaks
        .iter()
        .map(|&b| {
            let a = b - 1;
            let now = (slots[a].x + slots[a].size + slots[b].x) / 2.0;
            let then = (base(a) + icon + base(b)) / 2.0;
            whole(base(b) - (GAP + SEPARATOR) / 2.0) + now - then
        })
        .collect();
    Layout { x, width, depth, icon, slots, separators }
}

/// Where the plate of [`layout_groups`] is, `(x, width, depth)`, without
/// laying out its icons: the glass moves none of it, only `on` does. Nothing
/// allocated, for what is asked on every frame under the pointer.
pub fn plate_span(groups: &[usize], room: f32, icon: f32, magnify: f32, px: f32, on: f32) -> (f32, f32, f32) {
    let n: usize = groups.iter().sum();
    if n == 0 {
        return (0.0, 0.0, 0.0);
    }
    let seps = groups.iter().filter(|&&g| g > 0).count().saturating_sub(1) as f32;
    let fixed = PAD_X * 2.0 + GAP * (n - 1) as f32 + SEPARATOR * seps;
    let rest_depth = plate_depth(icon);
    let icon = icon.min(((room - 32.0 - fixed) / n as f32).floor()).max(16.0);
    let whole = |x: f32| (x * px).round() / px;
    let width = fixed + icon * n as f32;
    let left = whole((room - width) / 2.0);
    let on = on.clamp(0.0, 1.0);
    let wider =
        if on > 0.0 { hover_wider(n, width, room, icon, rest_depth, magnify.max(0.0), px) * on } else { 0.0 };
    (left - wider / 2.0, width + wider, rest_depth * (width + wider) / width)
}

/// How much wider the plate of `width` (at rest, `rest_depth` deep) is with
/// the pointer on the dock, in whole pixels on each side: in proportion with
/// its depth, as deep as the largest icon and the room above and below it
/// need, or wider if what the glass grows along the middle of the dock
/// ([`hover_room`]) needs more. Never wider than `room`.
fn hover_wider(n: usize, width: f32, room: f32, icon: f32, rest_depth: f32, magnify: f32, px: f32) -> f32 {
    if magnify <= 0.0 || width <= 0.0 {
        return 0.0;
    }
    let deeper = (plate_depth(icon * (1.0 + magnify)) / rest_depth - 1.0).max(0.0);
    let wanted = (width * deeper * px / 2.0).ceil() * 2.0 / px;
    let free = ((room - width).max(0.0) * px / 2.0).floor() * 2.0 / px;
    wanted.max(hover_room(n, icon, magnify, px)).min(free)
}

/// How much wider the plate is with the pointer on the dock: what the glass
/// grows at most, its middle over an icon or a gap (where its sum peaks), in
/// whole pixels on each side.
pub fn hover_room(n: usize, icon: f32, magnify: f32, px: f32) -> f32 {
    if magnify <= 0.0 {
        return 0.0;
    }
    // The bell of [`glass_over`] over a row of icons a pitch apart, summed
    // without a row in memory: it runs on every layout under the pointer.
    let pitch = icon + GAP;
    let reach = REACH * pitch;
    let bell = |d: f32| {
        let d = d.abs() / reach;
        if d < 1.0 { 0.5 * (1.0 + (std::f32::consts::PI * d).cos()) } else { 0.0 }
    };
    let most = (0..2 * n)
        .map(|k| (0..n).map(|i| bell(k as f32 * pitch / 2.0 - i as f32 * pitch)).sum::<f32>())
        .fold(0.0, f32::max);
    (icon * magnify * most * px / 2.0).ceil() * 2.0 / px
}

/// Where the icons' centres go when they have `sizes`: as near `rest` as can
/// be with `gaps[i]` between icons `i` and `i + 1`, and inside `bounds`. The
/// least move there is (pool adjacent violators, on the centres less the
/// room the icons before them need), so it changes smoothly with the sizes;
/// an icon its neighbours leave room for stays exactly where it rests.
fn spread(rest: &[f32], sizes: &[f32], gaps: &[f32], bounds: (f32, f32)) -> Vec<f32> {
    let n = rest.len();
    // The room the icons before each one need, from the first one's centre.
    let mut need = vec![0.0f32; n];
    for i in 1..n {
        need[i] = need[i - 1] + (sizes[i - 1] + sizes[i]) / 2.0 + gaps[i - 1];
    }
    // Pooled: (sum, count, first index).
    let mut pools: Vec<(f32, usize, usize)> = Vec::with_capacity(n);
    for i in 0..n {
        pools.push((rest[i] - need[i], 1, i));
        while pools.len() > 1 {
            let (s1, c1, _) = pools[pools.len() - 1];
            let (s0, c0, _) = pools[pools.len() - 2];
            if s0 / c0 as f32 <= s1 / c1 as f32 {
                break;
            }
            pools.pop();
            let last = pools.len() - 1;
            pools[last].0 += s1;
            pools[last].1 += c1;
        }
    }
    let lo = bounds.0 + sizes[0] / 2.0;
    let hi = bounds.1 - sizes[n - 1] / 2.0 - need[n - 1];
    let mut centres = vec![0.0; n];
    for &(sum, count, first) in &pools {
        let at = sum / count as f32;
        let held = if lo <= hi { at.clamp(lo, hi) } else { (lo + hi) / 2.0 };
        for i in first..first + count {
            centres[i] = if count == 1 && held == at { rest[i] } else { held + need[i] };
        }
    }
    centres
}

impl Layout {
    /// The icon at `x`, the gaps shared between neighbours.
    pub fn at(&self, x: f32) -> Option<usize> {
        // Half a gap on each side, and never past the middle of a gap the
        // glass made narrower (R-F57x 1): the next icon's edge is its own.
        let end = |s: &Slot| s.x + s.size;
        (0..self.slots.len()).find(|&i| {
            let s = &self.slots[i];
            let from = match i.checked_sub(1).map(|p| &self.slots[p]) {
                Some(p) => (s.x - GAP / 2.0).max((end(p) + s.x) / 2.0),
                None => s.x - GAP / 2.0,
            };
            let to = match self.slots.get(i + 1) {
                Some(n) => (end(s) + GAP / 2.0).min((end(s) + n.x) / 2.0),
                None => end(s) + GAP / 2.0,
            };
            x >= from && x < to
        })
    }

    /// Where, among the first `pinned` icons, one dropped at `x` goes.
    pub fn drop_at(&self, x: f32, pinned: usize) -> usize {
        let last = pinned.saturating_sub(1);
        self.slots.iter().take(pinned).position(|s| x < s.x + s.size + GAP / 2.0).unwrap_or(last)
    }
}

/// `keys` with the one at `from` moved to `to`.
pub fn moved(keys: &[String], from: usize, to: usize) -> Vec<String> {
    let mut out = keys.to_vec();
    if from < out.len() && to < out.len() {
        let key = out.remove(from);
        out.insert(to, key);
    }
    out
}

#[cfg(test)]
mod tests {

    /// [`plate_span`] is where [`layout_groups`] puts the plate, whatever the
    /// glass, the groups, the room, the scale or the way in.
    #[test]
    fn the_plate_span_is_the_layouts_plate() {
        for groups in [[10, 2, 2], [10, 0, 2], [3, 0, 0], [0, 4, 0], [30, 10, 2]] {
            for (room, px) in [(1280.0, 1.0), (2560.0, 1.5), (1707.0, 1.125), (600.0, 2.0)] {
                for on in [0.0, 0.3, 1.0] {
                    for x in [0.25, 0.5, 0.9] {
                        let open = glass_groups(&groups, room, 38.0, room * x);
                        let l = layout_groups(&groups, room, 38.0, 0.35, px, Some((on, &open)));
                        let (sx, sw, sd) = plate_span(&groups, room, 38.0, 0.35, px, on);
                        assert!(
                            (l.x - sx).abs() < 1e-3 && (l.width - sw).abs() < 1e-3 && (l.depth - sd).abs() < 1e-3,
                            "{groups:?} {room} {px} {on}"
                        );
                    }
                }
            }
        }
        assert_eq!(plate_span(&[0, 0, 0], 1280.0, 38.0, 0.35, 1.0, 1.0), (0.0, 0.0, 0.0));
    }

    /// Under the pointer the plate grows as much in depth as in width, from
    /// its rest size (the owner, 21/12: "na vertical e horizontal na mesma
    /// proporção"), and every icon, its largest too, keeps the room above it
    /// inside the plate, on the way in and out as well. The icon under the
    /// pointer grows a little: to 1.25 of itself by default.
    #[test]
    fn the_plate_grows_as_much_deep_as_wide_and_the_icons_stay_inside() {
        assert_eq!(MAGNIFY, 0.25);
        assert_eq!(DockConfig::default().magnify_scale, MAGNIFY);
        for groups in [[10, 2, 2], [3, 0, 0], [5, 1, 2], [30, 10, 2]] {
            for (room, px) in [(2560.0, 1.5), (1280.0, 1.0), (1707.0, 1.125)] {
                for icon in [38.0, 48.0] {
                    for magnify in [MAGNIFY, 0.35, 0.7] {
                        let rest = layout_groups(&groups, room, icon, magnify, px, None);
                        assert_eq!(rest.depth, plate_depth(icon), "at rest, as deep as ever");
                        for on in [0.1, 0.5, 1.0] {
                            for x in [0.2, 0.5, 0.71] {
                                // The glass opens along with `on` (the same curve, from the same start).
                                let open: Vec<f32> =
                                    glass_groups(&groups, room, rest.icon, room * x).iter().map(|o| o * on).collect();
                                let l = layout_groups(&groups, room, icon, magnify, px, Some((on, &open)));
                                let (wide, deep) = (l.width / rest.width, l.depth / rest.depth);
                                assert!((wide - deep).abs() < 1e-4, "{groups:?} {room} {on}: {wide} wide, {deep} deep");
                                let tallest = l.slots.iter().map(|s| s.size).fold(0.0, f32::max);
                                assert!(
                                    PLATE_DOT_ROOM + tallest <= l.depth - PLATE_PAD_TOP + 1e-3,
                                    "{groups:?} {room} {icon} {magnify} {on} {x}: an icon of {tallest} in {}",
                                    l.depth
                                );
                            }
                        }
                        // Where the dock has room, the largest icon grows all it is allowed to.
                        let open = glass_groups(&groups, room, rest.icon, room * 0.5);
                        let full = layout_groups(&groups, room, icon, magnify, px, Some((1.0, &open)));
                        if full.width < room - 64.0 {
                            let tallest = full.slots.iter().map(|s| s.size).fold(0.0, f32::max);
                            assert!(tallest > rest.icon * (1.0 + magnify) * 0.9, "{groups:?} {room} {icon} {magnify}");
                            assert!(full.depth > rest.depth, "deeper under the pointer");
                        }
                    }
                }
            }
        }
    }

    fn config_of(json: &str) -> DockConfig {
        let path = std::env::temp_dir().join(format!(
            "lume-dock-config-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::write(&path, json).unwrap();
        let cfg = DockConfig::read_at(&path);
        std::fs::remove_file(&path).unwrap();
        cfg
    }

    /// The Dock's exception: its defaults (the owner's macOS reference),
    /// the floor of its transparency, the compositor's steps for its blur,
    /// and a bad file or a wrong type leaves the defaults.
    #[test]
    fn the_docks_transparency_and_blur_are_what_settings_allow() {
        let d = DockConfig::default();
        assert_eq!((d.transparency, d.blur_strength), (TRANSPARENCY_DEFAULT, BLUR_STRENGTH_DEFAULT));
        assert_eq!((TRANSPARENCY_DEFAULT, BLUR_STRENGTH_DEFAULT), (0.335, 2));
        let both = |json: &str| {
            let c = config_of(json);
            (c.transparency, c.blur_strength)
        };
        assert_eq!(both("{}"), (0.335, 2));
        assert_eq!(both(r#"{"dock_transparency":0.5,"dock_blur_strength":4}"#), (0.5, 4));
        assert_eq!(both(r#"{"dock_transparency":0.05,"dock_blur_strength":0}"#), (TRANSPARENCY_MIN, 1));
        assert_eq!(both(r#"{"dock_transparency":3,"dock_blur_strength":99}"#), (1.0, BLUR_STRENGTH_MAX));
        assert_eq!(both(r#"{"dock_transparency":-1,"dock_blur_strength":-7}"#), (TRANSPARENCY_MIN, 1));
        assert_eq!(both(r#"{"dock_transparency":"clear","dock_blur_strength":[2]}"#), (0.335, 2));
        assert_eq!(both("{ not json"), (0.335, 2));
    }
    use super::*;

    /// A 1920 x 1200 display at (1920, 0), its desktop 2, the Dock's plate at
    /// the bottom middle.
    fn dodge_state(windows: &[(i32, i32, i32, i32, i32, bool)]) -> hypr::State {
        let monitor = hypr::Monitor {
            id: 2,
            name: "DP-2".into(),
            x: 1920,
            width: 1920,
            height: 1200,
            scale: 1.0,
            active_workspace: hypr::WorkspaceRef { id: 2, name: "2".into() },
            ..Default::default()
        };
        let clients = windows
            .iter()
            .enumerate()
            .map(|(i, &(x, y, w, h, ws, floating))| Client {
                address: format!("0x{i}"),
                class: "firefox".into(),
                mapped: true,
                at: [x, y],
                size: [w, h],
                floating,
                monitor: 2,
                workspace: hypr::WorkspaceRef { id: ws, name: ws.to_string() },
                ..Default::default()
            })
            .collect();
        hypr::State { monitors: vec![monitor], clients, ..Default::default() }
    }

    const PLATE: [f32; 4] = [700.0, 1136.0, 520.0, 64.0];

    #[test]
    fn the_dock_gets_out_of_the_way_of_a_window_over_it() {
        let cfg = DockConfig { autohide: true, autohide_tiled_only: true, ..DockConfig::default() };
        let over = |w: &[(i32, i32, i32, i32, i32, bool)]| should_autohide_over(&cfg, &dodge_state(w), "DP-2", PLATE);
        // Maximized (floating, so the tiled rule alone kept the Dock over it).
        assert!(over(&[(1920, 32, 1920, 1168, 2, true)]));
        // Full screen.
        assert!(over(&[(1920, 0, 1920, 1200, 2, true)]));
        // A tile reaching the bottom edge, gaps and all.
        assert!(over(&[(2928, 40, 904, 1152, 2, false)]));
        // A small window up the screen, one on another desktop, one minimized: the Dock stays.
        assert!(!over(&[(2200, 100, 600, 400, 2, true)]));
        assert!(!over(&[(1920, 32, 1920, 1168, 3, true)]));
        let mut min = dodge_state(&[(1920, 32, 1920, 1168, 2, true)]);
        min.clients[0].workspace.name = "special:min2".into();
        min.clients[0].workspace.id = 0;
        assert!(!should_autohide_over(&cfg, &min, "DP-2", PLATE));
        // Just above the plate: not in its way.
        assert!(!over(&[(1920, 32, 1920, 1100, 2, true)]));
        // Beside the plate, down to the edge: not in its way either.
        assert!(!over(&[(1920, 32, 600, 1168, 2, true)]));
    }

    #[test]
    fn the_dock_stays_when_it_does_not_hide_or_always_hides() {
        let maximized = dodge_state(&[(1920, 32, 1920, 1168, 2, true)]);
        let none = dodge_state(&[]);
        // Auto-hide off: the Dock is always there.
        let off = DockConfig { autohide: false, autohide_tiled_only: true, ..DockConfig::default() };
        assert!(!should_autohide_over(&off, &maximized, "DP-2", PLATE));
        // Plain auto-hide: hidden with or without windows.
        let always = DockConfig { autohide: true, autohide_tiled_only: false, ..DockConfig::default() };
        assert!(should_autohide_over(&always, &none, "DP-2", PLATE));
    }

    #[test]
    fn a_window_of_another_monitor_is_not_in_the_way() {
        // Two monitors, each with its own desktop 1 and 2: DP-1 at the left on
        // desktop 1, empty; DP-2 on desktop 2, its desktop 1 hidden with a
        // window in it, and one maximized on its active desktop.
        let mut st = dodge_state(&[(1920, 32, 1920, 1168, 2, true)]);
        st.monitors.push(hypr::Monitor {
            id: 1,
            name: "DP-1".into(),
            width: 1920,
            height: 1200,
            scale: 1.0,
            active_workspace: hypr::WorkspaceRef { id: 1, name: "1".into() },
            ..Default::default()
        });
        let left = [700.0, 1136.0, 520.0, 64.0];
        // DP-2's window on its active desktop is in DP-2's way only.
        assert!(window_over(&st, "DP-2", PLATE));
        assert!(!window_over(&st, "DP-1", left));
        // A window on DP-2's hidden desktop 1, over DP-1's plate (mirrored, or
        // reaching over the edge): DP-1's desktop is also 1, but it is not there.
        let mut hidden = st.clients[0].clone();
        hidden.address = "0xhidden".into();
        hidden.at = [0, 32];
        hidden.workspace = hypr::WorkspaceRef { id: 1, name: "1".into() };
        st.clients.push(hidden);
        assert!(!window_over(&st, "DP-1", left));
        // DP-1's own window is.
        let mut own = st.clients[0].clone();
        own.address = "0xown".into();
        own.at = [0, 32];
        own.monitor = 1;
        own.workspace = hypr::WorkspaceRef { id: 1, name: "1".into() };
        st.clients.push(own);
        assert!(window_over(&st, "DP-1", left));
    }

    fn win(address: &str, class: &str, focus: i32) -> Client {
        Client { address: address.into(), class: class.into(), mapped: true, focus_history_id: focus, ..Default::default() }
    }

    #[test]
    fn a_minimized_window_is_not_focused_and_a_click_brings_it_back() {
        let mut gone = win("0xa", "term", 0);
        gone.workspace.name = "special:min3".into();
        let app = App { windows: vec![gone.clone()], ..Default::default() };
        assert!(!app.focused() && app.hidden());
        assert_eq!(home(&gone), Some(3));
        // The one used last comes back, from where it is.
        assert_eq!(click(&app), Click::Raise("0xa".into(), "special:min3".into()));
        let app = App { windows: vec![gone, win("0xb", "term", 1)], ..Default::default() };
        assert!(!app.hidden() && app.shown().count() == 1 && app.minimized().count() == 1);
        assert_eq!(click(&app), Click::Raise("0xa".into(), "special:min3".into()));
    }

    fn keys(list: &[App]) -> Vec<&str> {
        list.iter().map(|a| a.key.as_str()).collect()
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pinned_first_then_running_in_a_steady_order() {
        let index = Index::default();
        let mut order = Vec::new();
        let fav = strings(&["files", "firefox"]);
        let a = apps(&[win("0x1", "Term", 1), win("0x2", "Firefox", 0), win("0x3", "Code", 2)], &fav, &mut order, &index);
        assert_eq!(keys(&a), ["files", "firefox", "term", "code"]);
        assert!(a[0].pinned && !a[0].running());
        assert!(a[1].pinned && a[1].focused());
        assert_eq!(a[1].class, "Firefox");
        // The stacking changes, the dock does not; a new app goes last.
        let b = apps(&[win("0x3", "Code", 0), win("0x4", "Mail", 3), win("0x1", "Term", 1)], &fav, &mut order, &index);
        assert_eq!(keys(&b), ["files", "firefox", "term", "code", "mail"]);
    }

    #[test]
    fn names_from_the_entry_or_the_class() {
        let index = Index::from_entries(vec![Entry {
            id: "org.gnome.Nautilus".into(),
            name: "Files".into(),
            ..Default::default()
        }]);
        let a = apps(&[win("0x1", "org.gnome.nautilus", 0), win("0x2", "dev.foo.my-app", 1)], &[], &mut Vec::new(), &index);
        assert_eq!(a[0].name, "Files");
        assert_eq!(a[1].name, "My App");
    }

    #[test]
    fn clicks_launch_raise_and_minimize() {
        let raise = |a: &str| Click::Raise(a.into(), String::new());
        let mut w1 = win("0x1", "a", 0);
        w1.workspace.id = 1;
        let app = |w: Vec<Client>| App { windows: w, ..Default::default() };
        assert_eq!(click(&app(vec![])), Click::Launch);
        assert_eq!(click(&app(vec![win("0x1", "a", 3), win("0x2", "a", 1)])), raise("0x2"));
        assert_eq!(click_with(&app(vec![win("0x1", "a", 3), win("0x2", "a", 0)]), false), raise("0x1"));
        assert_eq!(click_with(&app(vec![w1.clone()]), true), Click::Minimize("0x1".into(), 1));
        assert_eq!(click_with(&app(vec![w1]), false), Click::Nothing);
    }

    #[test]
    fn the_layout_is_centred_and_split() {
        let l = layout(2, 3, 1000.0, 48.0, None);
        assert!((l.x + l.width / 2.0 - 500.0).abs() <= 0.5);
        assert!(l.slots.iter().all(|s| s.size == 48.0));
        let sep = *l.separators.first().expect("pinned and others");
        assert!(sep > l.slots[1].x + 48.0 && sep < l.slots[2].x);
        assert!(layout(0, 3, 1000.0, 48.0, None).separators.is_empty());
        assert!(layout(0, 30, 1000.0, 48.0, None).width <= 1000.0);
    }

    #[test]
    fn at_rest_everything_is_on_whole_pixels() {
        for px in [1.0f32, 1.25, 1.5, 1.6, 2.0] {
            for room in [1920.0, 2560.0, 1707.0] {
                let l = layout_with(3, 4, room, 47.0, MAGNIFY, px, None);
                let open = vec![0.0; 7];
                assert_eq!(l, layout_with(3, 4, room, 47.0, MAGNIFY, px, Some((0.0, &open))), "the glass closed");
                // Wider with the pointer on it, its left edge still on a whole pixel.
                let on = layout_with(3, 4, room, 47.0, MAGNIFY, px, Some((1.0, &open)));
                assert!((on.x * px - (on.x * px).round()).abs() < 1e-2, "{} at {px}", on.x);
                let edges = l.slots.iter().map(|s| s.x).chain([l.x]).chain(l.separators.iter().copied());
                for x in edges {
                    assert!((x * px - (x * px).round()).abs() < 1e-2, "{x} at {px}");
                }
            }
        }
    }

    #[test]
    fn the_glass_grows_the_icon_under_the_pointer() {
        let flat = layout(3, 3, 1000.0, 48.0, None);
        for i in 0..6 {
            for at in [4.0, 12.0, 24.0, 36.0, 44.0] {
                let x = flat.slots[i].x + at;
                let open = glass(3, 3, 1000.0, 48.0, x);
                // Half way there too.
                let half: Vec<f32> = open.iter().map(|o| o / 2.0).collect();
                for (on, open) in [(0.5, &half), (1.0, &open)] {
                    let l = layout(3, 3, 1000.0, 48.0, Some((on, open)));
                    // Its neighbours make room, so near its sides the pointer can be over one of them.
                    let under = l.at(x).expect("over an icon");
                    assert!(under.abs_diff(i) <= 1, "icon {i}, {at} px in: {under}");
                    if at == 24.0 {
                        assert_eq!(under, i, "icon {i}, in its middle");
                    }
                    assert!(l.slots.iter().all(|s| s.size <= 48.0 * (1.0 + MAGNIFY) + 0.01));
                    assert!(l.slots.windows(2).all(|w| w[1].x >= w[0].x + w[0].size + GAP_MIN - 0.01));
                }
            }
        }
        let x = flat.slots[2].x + 24.0;
        let centre = layout(3, 3, 1000.0, 48.0, Some((1.0, &glass(3, 3, 1000.0, 48.0, x))));
        assert!((centre.slots[2].size - 48.0 * (1.0 + MAGNIFY)).abs() < 0.01);
    }

    /// The owner, 21/12: "the first hover widens it, then it does not change
    /// until the hover goes". With the pointer anywhere on the dock, the ends
    /// too, and the glass all or part of the way open over it, the plate is the
    /// same rectangle, the hover width, whatever the size and the glass; the
    /// icons stay inside it and do not run into each other.
    #[test]
    fn the_plate_has_one_width_under_the_pointer() {
        for (icon, magnify) in [(38.0, 0.25), (48.0, 0.25), (48.0, MAGNIFY), (64.0, 1.0), (36.0, 0.1)] {
            for (pinned, others) in [(7, 6), (10, 0), (3, 1), (1, 0)] {
                for px in [1.0, 1.5] {
                    let flat = layout_with(pinned, others, 1920.0, icon, magnify, px, None);
                    let wider =
                        hover_wider(pinned + others, flat.width, 1920.0, icon, plate_depth(icon), magnify, px);
                    let hover = (flat.x - wider / 2.0, flat.width + wider);
                    let (first, last) = (flat.slots[0].x, flat.slots[pinned + others - 1].x + icon);
                    let mut x = first - 60.0;
                    while x <= last + 60.0 {
                        let open = glass_over(&flat, x);
                        for k in [0.0f32, 0.1, 0.5, 1.0] {
                            let part: Vec<f32> = open.iter().map(|o| o * k).collect();
                            let l = layout_with(pinned, others, 1920.0, icon, magnify, px, Some((1.0, &part)));
                            assert_eq!((l.x, l.width), hover, "{icon} {magnify} at {x}");
                            let (a, z) = (l.slots[0], l.slots[l.slots.len() - 1]);
                            assert!(a.x >= l.x + PAD_MIN - 0.01 && z.x + z.size <= l.x + l.width - PAD_MIN + 0.01);
                            assert!(l.slots.windows(2).all(|w| w[1].x >= w[0].x + w[0].size + GAP_MIN - 0.01));
                        }
                        x += 3.0;
                    }
                    // Coming in, half way: in between; at rest: the rest width.
                    let half = layout_with(pinned, others, 1920.0, icon, magnify, px, Some((0.5, &[])));
                    assert!(half.width >= flat.width && half.width <= hover.1);
                    assert_eq!(layout_with(pinned, others, 1920.0, icon, magnify, px, Some((0.0, &[]))), flat);
                }
            }
        }
    }

    /// The owner, 21/12: "on macOS only what I pass the pointer over moves,
    /// the rest is still". The pointer walks a quarter of a pixel a frame
    /// along the middle of the dock, with his icons and glass: an icon the
    /// glass does not reach does not move at all, and the ones it does move
    /// a little and smoothly.
    #[test]
    fn icons_away_from_the_pointer_stay_still() {
        let (pinned, others, room, icon) = (10, 7, 1920.0, 38.0);
        // His glass before and since 21/12.
        for (magnify, px) in [(0.25, 1.0), (0.25, 1.5), (0.35, 1.0), (0.35, 1.5)] {
            let flat = layout_with(pinned, others, room, icon, magnify, px, None);
            let (from, to) = (flat.slots[6].x, flat.slots[8].x + icon);
            let walk: Vec<(f32, Layout)> = (0..)
                .map(|k| from + k as f32 * 0.25)
                .take_while(|&x| x <= to)
                .map(|x| (x, layout_with(pinned, others, room, icon, magnify, px, Some((1.0, &glass_over(&flat, x))))))
                .collect();
            let mut away = 0;
            for i in 0..pinned + others {
                let c = flat.slots[i].x + icon / 2.0;
                if walk.iter().all(|(x, _)| (c - x).abs() >= REACH * (icon + GAP)) {
                    away += 1;
                    assert!(walk.iter().all(|(_, l)| l.slots[i] == flat.slots[i]), "icon {i} moved at {px}");
                }
                let step = walk.windows(2).map(|w| (w[1].1.slots[i].x - w[0].1.slots[i].x).abs()).fold(0.0, f32::max);
                assert!(step < 0.2, "icon {i} jumped {step} px in a frame at {px}");
            }
            assert!(away >= 4, "{away}");
        }
    }

    #[test]
    fn favorites_keep_the_rest_of_the_file() {
        let dir = std::env::temp_dir().join(format!("lume-dock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark","dock_favorites":["a","a"]}"#).unwrap();
        assert_eq!(favorites_at(&path), ["a"]);
        save_favorites_at(&path, &moved(&strings(&["a", "b", "c"]), 0, 2)).unwrap();
        assert_eq!(favorites_at(&path), ["b", "c", "a"]);
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"theme\": \"dark\""));
        std::fs::remove_dir_all(&dir).unwrap();
        // No file: nothing is written from defaults.
        assert!(save_favorites_at(&path, &[]).is_err());
    }

    #[test]
    fn lower_monitor_assumes_dock_for_vertical_stack() {
        let mon = |name: &str, x: i32, y: i32, w: i32, h: i32, scale: f64| hypr::Monitor {
            name: name.into(),
            x,
            y,
            width: w,
            height: h,
            scale,
            ..Default::default()
        };
        let mons = vec![
            mon("eDP-1", 0, 191, 1920, 1200, 1.2),
            mon("HDMI-A-1", 1600, 0, 3840, 2160, 1.6),
            mon("DP-2", 2073, 1350, 1920, 1200, 1.2),
        ];

        assert_eq!(dock_outputs(&mons), vec!["eDP-1", "DP-2"]);
        assert_eq!(dock_output_for(&mons, "eDP-1"), Some("eDP-1"));
        assert_eq!(dock_output_for(&mons, "HDMI-A-1"), Some("DP-2"));
        assert_eq!(dock_output_for(&mons, "DP-2"), Some("DP-2"));
    }

    /// M4: the Dock's trigger spans are the parts lume-comp's edge barrier
    /// holds (`held_spans` in `lume::edge_barrier`, same table): a part under
    /// 4 px is no part, for both.
    #[test]
    fn dock_trigger_spans_match_the_barrier() {
        let mon = |name: &str, x: i32, y: i32, w: i32, h: i32, scale: f64| hypr::Monitor {
            name: name.into(),
            x,
            y,
            width: w,
            height: h,
            scale,
            ..Default::default()
        };
        let mons = vec![mon("HDMI-A-1", 1280, 0, 3840, 2160, 1.5), mon("DP-2", 1690, 1440, 1920, 1200, 1.0)];
        let spans = |a: f32, b: f32, inside: bool| {
            let cfg = DockConfig { edge_handle_a: a, edge_handle_b: b, edge_dock_inside: inside, ..Default::default() };
            dock_trigger_spans(&cfg, &mons, "HDMI-A-1", 2560.0)
                .into_iter()
                .map(|(x0, x1)| (x0.round(), x1.round()))
                .collect::<Vec<_>>()
        };
        assert_eq!(spans(30.0, 70.0, true), vec![(768.0, 1792.0)]);
        assert_eq!(spans(30.0, 70.0, false), vec![(0.0, 768.0), (1792.0, 2560.0)]);
        assert_eq!(spans(50.0, 50.0, true), vec![]);
        assert_eq!(spans(0.0, 0.0, true), vec![]);
        assert_eq!(spans(0.05, 99.95, false), vec![]);
        assert_eq!(spans(0.0, 100.0, false), vec![]);
        assert_eq!(spans(0.0, 100.0, true), vec![(0.0, 2560.0)]);
    }

    /// lume-comp reports mode pixels, scale and logical positions (`state_from_wm`):
    /// the stack of the report (HDMI-A-1 3840x2160 at 1.5 over a DP-2 that is not
    /// centred under it, eDP-1 on the left, SIDECAR-1 on the right) is found.
    #[test]
    fn lume_comp_outputs_find_the_monitor_below() {
        let out = |name: &str, x: i32, y: i32, width: i32, height: i32, scale: f64| lume_wm::WmOutput {
            name: name.into(),
            x,
            y,
            width,
            height,
            scale,
            ..Default::default()
        };
        let wm = lume_wm::WmState {
            compositor: "lume-comp".into(),
            outputs: vec![
                out("eDP-1", 0, 400, 1920, 1200, 1.5),
                out("HDMI-A-1", 1280, 0, 3840, 2160, 1.5),
                out("DP-2", 1690, 1440, 1920, 1200, 1.0),
                out("SIDECAR-1", 3840, 200, 2388, 1668, 2.0),
            ],
            ..Default::default()
        };
        let mons = hypr::state_from_wm(&wm).monitors;
        assert_eq!(monitor_below(&mons, "HDMI-A-1").map(|m| m.name.as_str()), Some("DP-2"));
        for name in ["eDP-1", "DP-2", "SIDECAR-1"] {
            assert!(monitor_below(&mons, name).is_none(), "{name}");
        }
        assert_eq!(dock_output_for(&mons, "HDMI-A-1"), Some("DP-2"));
    }

    /// Where the glass narrows a gap below GAP, the pointer over an icon's
    /// edge is over that icon, not its neighbour (R-F57x 1); at rest each icon
    /// still takes half a gap on each side, and the separator's room none.
    #[test]
    fn the_pointer_over_an_icon_is_over_that_icon() {
        let (icon, magnify) = (38.0, 0.35);
        let flat = layout_with(10, 3, 1920.0, icon, magnify, 1.0, None);
        let mut narrowed = 0;
        for i in 0..13 {
            let x = flat.slots[i].x + icon / 2.0;
            let l = layout_with(10, 3, 1920.0, icon, magnify, 1.0, Some((1.0, &glass_over(&flat, x))));
            for (k, w) in l.slots.windows(2).enumerate() {
                let gap = w[1].x - (w[0].x + w[0].size);
                if gap < GAP - 0.5 {
                    narrowed += 1;
                }
                assert_eq!(l.at(w[1].x + 0.01), Some(k + 1), "edge of icon {}", k + 1);
                assert_eq!(l.at(w[0].x + w[0].size - 0.01), Some(k), "edge of icon {k}");
            }
        }
        assert!(narrowed > 0, "the glass narrowed no gap: nothing was tested");
        for (k, s) in flat.slots.iter().enumerate() {
            assert_eq!(flat.at(s.x - GAP / 2.0 + 0.01), Some(k));
            assert_eq!(flat.at(s.x + s.size + GAP / 2.0 - 0.01), Some(k));
        }
        assert_eq!(flat.at(flat.separators[0]), None);
    }

    /// The room under the pointer is what the glass grows at most (the same
    /// sum as `glass_over` over a row), none without a glass, and never more
    /// than the screen has (R-F57x 2 and 3).
    #[test]
    fn the_hover_room_is_the_glass_at_most_and_fits_the_screen() {
        for n in [1, 3, 7, 13, 17] {
            for icon in [36.0, 38.0, 48.0, 64.0] {
                let pitch = icon + GAP;
                let row = Layout {
                    icon,
                    slots: (0..n).map(|i| Slot { x: i as f32 * pitch, size: 0.0 }).collect(),
                    ..Layout::default()
                };
                let most =
                    (0..2 * n).map(|k| glass_over(&row, k as f32 * pitch / 2.0).iter().sum::<f32>()).fold(0.0, f32::max);
                for (magnify, px) in [(0.25, 1.0), (0.35, 1.5), (0.7, 1.0), (1.0, 2.0)] {
                    let want = (icon * magnify * most * px / 2.0).ceil() * 2.0 / px;
                    assert!((hover_room(n, icon, magnify, px) - want).abs() < 1e-3, "{n} {icon} {magnify} {px}");
                }
                assert_eq!(hover_room(n, icon, 0.0, 1.0), 0.0);
            }
        }
        // A dock with no room to spare: at rest it fills the screen less 32 px, under the pointer no more than all of it.
        for (n, room) in [(40, 1920.0), (20, 1080.0)] {
            let flat = layout_with(n, 0, room, 48.0, 0.7, 1.0, None);
            let open = glass_over(&flat, room / 2.0);
            let l = layout_with(n, 0, room, 48.0, 0.7, 1.0, Some((1.0, &open)));
            assert!(l.x >= 0.0 && l.x + l.width <= room, "{n} in {room}: {} + {}", l.x, l.width);
            assert!(l.slots.windows(2).all(|w| w[1].x >= w[0].x + w[0].size + GAP_MIN - 0.01));
        }
    }

    /// The places come last, after a separator of their own: the pinned
    /// apps, the others, the places, a separator between two groups that
    /// have icons, each line in the middle of its room; the glass and the
    /// one hover width hold over all of them.
    #[test]
    fn the_places_come_after_a_separator_of_their_own() {
        let three = layout_groups(&[5, 2, 2], 1920.0, 38.0, 0.35, 1.0, None);
        assert_eq!(three.slots.len(), 9);
        assert_eq!(three.separators.len(), 2);
        for (&sep, b) in three.separators.iter().zip([5, 7]) {
            let (a, b) = (&three.slots[b - 1], &three.slots[b]);
            assert!((sep - (a.x + a.size + b.x) / 2.0).abs() < 0.51, "{sep}");
            assert!((b.x - (a.x + a.size) - (GAP + SEPARATOR)).abs() < 0.01);
        }
        // No others: one separator, before the places. No places: as before.
        assert_eq!(layout_groups(&[5, 0, 2], 1920.0, 38.0, 0.35, 1.0, None).separators.len(), 1);
        assert_eq!(layout_groups(&[5, 2, 0], 1920.0, 38.0, 0.35, 1.0, None), layout_with(5, 2, 1920.0, 38.0, 0.35, 1.0, None));
        let wider = hover_wider(9, three.width, 1920.0, 38.0, plate_depth(38.0), 0.35, 1.0);
        let (first, last) = (three.slots[0].x, three.slots[8].x + 38.0);
        let mut x = first - 20.0;
        while x <= last + 20.0 {
            let open = glass_groups(&[5, 2, 2], 1920.0, 38.0, x);
            let l = layout_groups(&[5, 2, 2], 1920.0, 38.0, 0.35, 1.0, Some((1.0, &open)));
            assert_eq!((l.x, l.width), (three.x - wider / 2.0, three.width + wider), "pointer at {x}");
            assert!(l.slots.windows(2).all(|w| w[1].x >= w[0].x + w[0].size + GAP_MIN - 0.01));
            assert!(l.separators.iter().zip([5, 7]).all(|(&s, b)| s > l.slots[b - 1].x + l.slots[b - 1].size && s < l.slots[b].x));
            x += 3.0;
        }
    }

    #[test]
    fn downloads_is_the_user_dirs_one_or_home_downloads() {
        let home = Path::new("/home/u");
        assert_eq!(downloads_in("XDG_DOWNLOAD_DIR=\"$HOME/Baixados\"\n", home), home.join("Baixados"));
        assert_eq!(downloads_in("# x\nXDG_DOWNLOAD_DIR=\"/data/dl\"", home), PathBuf::from("/data/dl"));
        // Unset, the home itself (xdg-user-dirs turns one off so) or nothing: ~/Downloads.
        for dirs in ["", "XDG_DOWNLOAD_DIR=\"$HOME/\"", "XDG_DESKTOP_DIR=\"$HOME/Desktop\""] {
            assert_eq!(downloads_in(dirs, home), home.join("Downloads"), "{dirs}");
        }
        let places = places(true);
        assert_eq!(places.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Downloads", "Trash"]);
        assert!(places.iter().all(|a| is_place(&a.key) && !a.pinned && a.windows.is_empty()));
        assert_eq!(places[1].class, "user-trash-full");
        assert_eq!(sh_word("/a b/it's"), "'/a b/it'\\''s'");
    }
}
