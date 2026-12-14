//! Multitasking (MultitaskingPage.qml): workspace count and swipe gesture,
//! dwindle split behavior, per-app "always on every workspace" pinning, and
//! scratchpad (special workspace) dim opacity.
//!
//! The five Hyprland options and the open window list are read over Hyprland's
//! socket (`j/getoption`, `j/clients`) once per visit (`new`/`shown`). Option
//! changes apply live via `eval hl.config(...)` and, as in the QML, are not
//! written to Hyprland's config files. Pinning persists `pinned_apps` to
//! `settings.json`, reloads Hyprland so `~/.config/hypr/config/pinned.lua`
//! rebuilds its window rules, and then runs `eval` to pin or unpin windows of
//! that class that are already open.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::border::Radius;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::gradient::Linear;
use cosmic::iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Gradient, Path, Stroke};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Font, Length, Pixels, Point, Rectangle, Size,
    Subscription, Task, mouse,
};
use cosmic::widget::{self, container};
use serde_json::json;

use super::Ctx;
use crate::look::Look;
use crate::widgets::{
    self, RADIUS_SQUIRCLE, card, card_flush, fill, group, page, row, select, slider, slider_row,
    stepper, switch, switch_row, text,
};
use lume_settings_core::multitasking::{self as mt, MultitaskingState};
use lume_shell_core::dock::{
    DockConfig, DockDisplayMode, DockPosition, EdgeBarrier, dock_outputs_for_config,
    dock_position_for, dock_trigger_spans, monitor_below, primary_monitor_name,
};
use lume_shell_core::hypr;

const TOPOLOGY_CANVAS_H: f32 = 280.0;

#[derive(Debug, Clone, Default)]
pub struct ReadResult {
    workspace_limit: Option<i64>,
    workspace_swipe: Option<bool>,
    preserve_split: Option<bool>,
    force_split: Option<usize>,
    dim_special: Option<f64>,
    open_classes: Option<Vec<String>>,
    monitors: Option<Vec<hypr::Monitor>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgePreset {
    CenterDock,
    CenterPass,
    LeftDock,
    RightDock,
    NonOverlap,
}

impl EdgePreset {
    fn label(self) -> &'static str {
        match self {
            Self::CenterDock => "Center Dock · Sides Pass",
            Self::CenterPass => "Center Pass · Sides Dock",
            Self::LeftDock => "Left Dock · Right Pass",
            Self::RightDock => "Left Pass · Right Dock",
            Self::NonOverlap => "Non-Overlapping Corners",
        }
    }

    fn bounds(self, monitors: &[hypr::Monitor]) -> (f32, f32, bool) {
        match self {
            Self::CenterDock => (30.0, 70.0, true),
            Self::CenterPass => (24.0, 76.0, false),
            Self::LeftDock => (0.0, 38.0, true),
            Self::RightDock => (62.0, 100.0, true),
            Self::NonOverlap => {
                if let Some((_, _, start, end)) = stacked_overlap_pct(monitors) {
                    (start.round(), end.round(), false)
                } else {
                    (11.0, 86.0, false)
                }
            }
        }
    }
}

/// Returns `(upper_name, lower_name, overlap_start_pct, overlap_end_pct)` for
/// the primary stacked pair of monitors, if any monitor sits directly beneath another.
fn stacked_overlap_pct(monitors: &[hypr::Monitor]) -> Option<(String, String, f32, f32)> {
    let primary = primary_monitor_name(monitors);
    let upper = primary
        .and_then(|p| monitors.iter().find(|m| m.name == p))
        .filter(|m| monitor_below(monitors, &m.name).is_some())
        .or_else(|| monitors.iter().find(|m| monitor_below(monitors, &m.name).is_some()))?;
    let lower = monitor_below(monitors, &upper.name)?;
    let (uw, _) = upper.logical_size();
    let (lw, _) = lower.logical_size();
    let uw = uw.max(1.0);
    let start = (((lower.x - upper.x) as f32 / uw) * 100.0).clamp(0.0, 94.0);
    let end = ((((lower.x - upper.x) as f32 + lw) / uw) * 100.0).clamp(start + 6.0, 100.0);
    Some((upper.name.clone(), lower.name.clone(), start, end))
}

const TOPBAR_STYLE_KEYS: [&str; 6] = ["transparent", "glass", "islands", "multi_islands", "floating", "solid"];
const TOPBAR_STYLE_LABELS: [&str; 6] = [
    "Transparent (Tahoe)",
    "Glass",
    "Islands (3)",
    "Multi-Islands",
    "Floating",
    "Solid",
];
const TAHOE_INK_KEYS: [&str; 3] = ["auto", "light", "dark"];
const TAHOE_INK_LABELS: [&str; 3] = ["Auto (wallpaper)", "White", "Dark"];

pub struct Page {
    state: MultitaskingState,
    monitors: Vec<hypr::Monitor>,
    force_split_labels: Vec<String>,
    autohide_tiled_labels: Vec<String>,
    dock_display_mode_labels: Vec<String>,
    dock_barrier_labels: Vec<String>,
    specific_display_names: Vec<String>,
    specific_display_labels: Vec<String>,
    topbar_style_labels: Vec<String>,
    tahoe_ink_labels: Vec<String>,
    icons: HashMap<String, widget::icon::Handle>,
    /// Live drag preview for the Dock sliders (persisted on release).
    dock_size: Option<f32>,
    dock_mag: Option<f32>,
    dock_preview: Option<f32>,
    dock_edge_dwell: Option<f32>,
    /// Live drag preview `(handle_a, handle_b)` on the shared edge bar.
    dock_edge_drag: Option<(f32, f32)>,
    /// Live cursor hover percentage (0..100) along the shared seam.
    dock_edge_hover_pct: Option<f32>,
    /// Live drag preview for the Topbar geometry sliders (persisted on release).
    topbar_radius: Option<f32>,
    topbar_margin: Option<f32>,
    topbar_scrim_opacity: Option<f32>,
    /// Generation counter for coalescing rapid pin toggles into one reload
    /// (matching `MultitaskingPage.qml`'s 120 ms `applyPinTimer`).
    pin_gen: u64,
    pending_pins: Vec<(String, bool)>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(ReadResult),
    TopbarStyle(usize),
    OpenIslandSettings,
    TahoeInk(usize),
    TopbarBool(&'static str, bool),
    TopbarRadius(f32),
    TopbarRadiusDone,
    TopbarMargin(f32),
    TopbarMarginDone,
    TopbarScrimOpacity(f32),
    TopbarScrimOpacityDone,
    DockEnabled(bool),
    DockAutohide(bool),
    DockAutohideTiledOnly(bool),
    DockAutohideTiledRule(usize),
    DockClickMinimize(bool),
    DockIconSize(f32),
    DockIconSizeDone,
    DockMagnify(bool),
    DockMagnifyScale(f32),
    DockMagnifyScaleDone,
    DockPreviewSize(f32),
    DockPreviewSizeDone,
    DockDisplayMode(usize),
    DockSpecificDisplay(usize),
    DockPrimaryPosition(DockPosition),
    DockAutoSidebarBelow(bool),
    DockAutoSidebarSide(DockPosition),
    DockSplitEdge(bool),
    DockEdgePreset(EdgePreset),
    DockEdgeDrag(u8, f32),
    DockEdgeDragDone,
    DockEdgeHover(Option<f32>),
    DockEdgeDwell(f32),
    DockEdgeDwellDone,
    DockEdgeBarrier(usize),
    WorkspaceLimit(f32),
    WorkspaceSwipe(bool),
    PreserveSplit(bool),
    ForceSplit(usize),
    DimSpecial(f32),
    SetPinned(String, bool),
    ApplyPins(u64),
    Done,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let (wl, swipe, preserve, force, dim, clients, monitors) = tokio::join!(
            hypr::request("j/getoption misc:workspace_limit"),
            hypr::request("j/getoption gestures:workspace_swipe"),
            hypr::request("j/getoption dwindle:preserve_split"),
            hypr::request("j/getoption dwindle:force_split"),
            hypr::request("j/getoption decoration:dim_special"),
            hypr::request("j/clients"),
            hypr::request("j/monitors"),
        );
        Msg::Read(ReadResult {
            workspace_limit: wl.ok().and_then(|j| mt::parse_workspace_limit(&j)),
            workspace_swipe: swipe.ok().and_then(|j| mt::parse_bool_option(&j)),
            preserve_split: preserve.ok().and_then(|j| mt::parse_bool_option(&j)),
            force_split: force.ok().and_then(|j| mt::parse_force_split(&j)),
            dim_special: dim.ok().and_then(|j| mt::parse_dim_special(&j)),
            open_classes: clients.ok().map(|j| mt::parse_open_classes(&j)),
            monitors: monitors.ok().and_then(|j| serde_json::from_str::<Vec<hypr::Monitor>>(&j).ok()),
        })
    })
}

async fn hypr_send(request: &str, label: &str) {
    match hypr::request(request).await {
        Ok(resp) => {
            let r = resp.trim();
            if !r.is_empty() && r != "ok" {
                log::warn!("hyprland {label}: {r}");
            }
        }
        Err(e) => log::warn!("hyprland {label}: {e}"),
    }
}

fn apply_hypr(request: String, label: &'static str) -> Task<Msg> {
    Task::future(async move {
        hypr_send(&request, label).await;
        Msg::Done
    })
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let mut page = Page {
            state: MultitaskingState::default(),
            monitors: Vec::new(),
            force_split_labels: mt::FORCE_SPLIT_LABELS.iter().map(|s| (*s).to_string()).collect(),
            autohide_tiled_labels: lume_shell_core::dock::AutohideTiledRule::LABELS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            dock_display_mode_labels: DockDisplayMode::LABELS.iter().map(|s| (*s).to_string()).collect(),
            dock_barrier_labels: EdgeBarrier::LABELS.iter().map(|s| (*s).to_string()).collect(),
            specific_display_names: Vec::new(),
            specific_display_labels: Vec::new(),
            topbar_style_labels: TOPBAR_STYLE_LABELS.iter().map(|s| (*s).to_string()).collect(),
            tahoe_ink_labels: TAHOE_INK_LABELS.iter().map(|s| (*s).to_string()).collect(),
            icons: HashMap::new(),
            dock_size: None,
            dock_mag: None,
            dock_preview: None,
            dock_edge_dwell: None,
            dock_edge_drag: None,
            dock_edge_hover_pct: None,
            topbar_radius: None,
            topbar_margin: None,
            topbar_scrim_opacity: None,
            pin_gen: 0,
            pending_pins: Vec::new(),
        };
        page.cache_icons(&ctx.store.strings(mt::PINNED_APPS_KEY));
        (page, read())
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.cache_icons(&ctx.store.strings(mt::PINNED_APPS_KEY));
        read()
    }

    fn sync_monitor_labels(&mut self) {
        let primary = primary_monitor_name(&self.monitors).map(str::to_string);
        self.specific_display_names.clear();
        self.specific_display_labels.clear();
        for m in &self.monitors {
            self.specific_display_names.push(m.name.clone());
            let role = if primary.as_deref() == Some(m.name.as_str()) {
                " · Primary"
            } else {
                ""
            };
            self.specific_display_labels
                .push(format!("{} ({}×{}{role})", m.name, m.width, m.height));
        }
    }

    fn cache_icons(&mut self, classes: &[String]) {
        for cls in classes {
            let key = cls.to_lowercase();
            self.icons.entry(key.clone()).or_insert_with(|| crate::icons::app_icon(&key));
        }
    }

    fn icon_for(&self, cls: &str) -> widget::icon::Handle {
        let key = cls.to_lowercase();
        self.icons.get(&key).cloned().unwrap_or_else(|| crate::icons::app_icon(&key))
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(r) => {
                if let Some(wl) = r.workspace_limit {
                    self.state.workspace_limit = wl;
                }
                if let Some(swipe) = r.workspace_swipe {
                    self.state.workspace_swipe = swipe;
                }
                if let Some(preserve) = r.preserve_split {
                    self.state.preserve_split = preserve;
                }
                if let Some(force) = r.force_split {
                    self.state.force_split = force;
                }
                if let Some(dim) = r.dim_special {
                    self.state.dim_special = dim;
                }
                if let Some(classes) = r.open_classes {
                    self.cache_icons(&classes);
                    self.state.open_classes = classes;
                }
                if let Some(monitors) = r.monitors {
                    self.monitors = monitors;
                    self.sync_monitor_labels();
                }
                self.cache_icons(&ctx.store.strings(mt::PINNED_APPS_KEY));
            }
            Msg::TopbarStyle(i) => {
                if let Some(&key) = TOPBAR_STYLE_KEYS.get(i) {
                    ctx.set("topbar_style", json!(key));
                }
            }
            Msg::OpenIslandSettings => {
                ctx.goto = Some(crate::sections::Section::Island);
            }
            Msg::TahoeInk(i) => {
                if let Some(&key) = TAHOE_INK_KEYS.get(i) {
                    ctx.set("topbar_tahoe_ink", json!(key));
                }
            }
            Msg::TopbarBool(key, on) => ctx.set(key, json!(on)),
            Msg::TopbarRadius(v) => self.topbar_radius = Some(v),
            Msg::TopbarRadiusDone => {
                if let Some(v) = self.topbar_radius.take() {
                    ctx.set("topbar_radius", json!(v.round().clamp(6.0, 16.0)));
                }
            }
            Msg::TopbarMargin(v) => self.topbar_margin = Some(v),
            Msg::TopbarMarginDone => {
                if let Some(v) = self.topbar_margin.take() {
                    ctx.set("topbar_margin", json!(v.round().clamp(0.0, 16.0)));
                }
            }
            Msg::TopbarScrimOpacity(v) => {
                let pct = v.round().clamp(4.0, 75.0);
                self.topbar_scrim_opacity = Some(pct / 100.0);
            }
            Msg::TopbarScrimOpacityDone => {
                if let Some(v) = self.topbar_scrim_opacity.take() {
                    let clean = ((v.clamp(0.04, 0.75) * 100.0).round()) / 100.0;
                    ctx.set("topbar_tahoe_scrim_opacity", json!(clean));
                }
            }
            Msg::DockEnabled(on) => ctx.set("dock_enabled", json!(on)),
            Msg::DockAutohide(on) => ctx.set("dock_autohide", json!(on)),
            Msg::DockAutohideTiledOnly(on) => ctx.set("dock_autohide_tiled_only", json!(on)),
            Msg::DockAutohideTiledRule(idx) => {
                let rule = lume_shell_core::dock::AutohideTiledRule::from_index(idx);
                ctx.set("dock_autohide_tiled_rule", json!(rule.as_key()));
            }
            Msg::DockClickMinimize(on) => ctx.set("dock_click_minimize", json!(on)),
            Msg::DockIconSize(v) => self.dock_size = Some(v),
            Msg::DockIconSizeDone => {
                if let Some(v) = self.dock_size.take() {
                    ctx.set("dock_icon_size", json!(v.round().clamp(36.0, 64.0)));
                }
            }
            Msg::DockMagnify(on) => ctx.set("dock_magnify", json!(on)),
            Msg::DockMagnifyScale(v) => self.dock_mag = Some(v),
            Msg::DockMagnifyScaleDone => {
                if let Some(v) = self.dock_mag.take() {
                    let scale = ((v.round().clamp(10.0, 100.0) / 100.0) * 100.0).round() / 100.0;
                    ctx.set("dock_magnify_scale", json!(scale));
                }
            }
            Msg::DockPreviewSize(v) => self.dock_preview = Some(v),
            Msg::DockPreviewSizeDone => {
                if let Some(v) = self.dock_preview.take() {
                    ctx.set(
                        "dock_preview_size",
                        json!(v.round().clamp(
                            lume_shell_core::dock::PREVIEW_SIZE_MIN,
                            lume_shell_core::dock::PREVIEW_SIZE_MAX,
                        )),
                    );
                }
            }
            Msg::DockDisplayMode(idx) => {
                let mode = DockDisplayMode::from_index(idx);
                ctx.set("dock_display_mode", json!(mode.as_key()));
                if mode == DockDisplayMode::Specific && ctx.store.str("dock_specific_display", "").is_empty() {
                    if let Some(first) = primary_monitor_name(&self.monitors)
                        .or_else(|| self.monitors.first().map(|m| m.name.as_str()))
                    {
                        ctx.set("dock_specific_display", json!(first));
                    }
                }
            }
            Msg::DockSpecificDisplay(idx) => {
                if let Some(name) = self.specific_display_names.get(idx) {
                    ctx.set("dock_specific_display", json!(name));
                }
            }
            Msg::DockPrimaryPosition(pos) => {
                ctx.set("dock_primary_position", json!(pos.as_key()));
                if pos.is_vertical() {
                    ctx.set("dock_auto_sidebar_side", json!(pos.as_key()));
                }
            }
            Msg::DockAutoSidebarBelow(on) => {
                ctx.set("dock_auto_sidebar_below", json!(on));
            }
            Msg::DockAutoSidebarSide(side) => {
                if side.is_vertical() {
                    ctx.set("dock_auto_sidebar_side", json!(side.as_key()));
                }
            }
            Msg::DockSplitEdge(on) => {
                ctx.set("dock_split_edge", json!(on));
                if !on {
                    self.dock_edge_hover_pct = None;
                }
            }
            Msg::DockEdgePreset(preset) => {
                let (a, b, inside) = preset.bounds(&self.monitors);
                self.dock_edge_drag = None;
                ctx.set("dock_edge_handle_a", json!(a));
                ctx.set("dock_edge_handle_b", json!(b));
                ctx.set("dock_edge_dock_inside", json!(inside));
            }
            Msg::DockEdgeDrag(which, pct) => {
                let cfg = DockConfig::from_store(&ctx.store);
                let (mut a, mut b) = self
                    .dock_edge_drag
                    .unwrap_or((cfg.edge_handle_a, cfg.edge_handle_b));
                let p = pct.round().clamp(0.0, 100.0);
                if which == 0 {
                    a = p.min((b - 6.0).max(0.0));
                } else {
                    b = p.max((a + 6.0).min(100.0));
                }
                self.dock_edge_drag = Some((a, b));
                self.dock_edge_hover_pct = Some(p);
            }
            Msg::DockEdgeDragDone => {
                if let Some((a, b)) = self.dock_edge_drag.take() {
                    ctx.set("dock_edge_handle_a", json!(a.round().clamp(0.0, 100.0)));
                    ctx.set("dock_edge_handle_b", json!(b.round().clamp(0.0, 100.0)));
                }
            }
            Msg::DockEdgeHover(pct) => {
                self.dock_edge_hover_pct = pct;
            }
            Msg::DockEdgeDwell(v) => {
                self.dock_edge_dwell = Some(((v / 10.0).round() * 10.0).clamp(30.0, 260.0));
            }
            Msg::DockEdgeDwellDone => {
                if let Some(v) = self.dock_edge_dwell.take() {
                    ctx.set("dock_edge_dwell_ms", json!(v.round().clamp(30.0, 260.0) as u32));
                }
            }
            Msg::DockEdgeBarrier(idx) => {
                let barrier = EdgeBarrier::from_index(idx);
                ctx.set("dock_edge_barrier", json!(barrier.as_key()));
            }
            Msg::WorkspaceLimit(v) => {
                let limit = mt::clamp_workspace_limit(v);
                if limit != self.state.workspace_limit {
                    self.state.workspace_limit = limit;
                    ctx.set_in_object(mt::SETTINGS_KEY, "workspaceLimit", json!(limit));
                    return apply_hypr(mt::eval_workspace_limit(limit), "workspace_limit");
                }
            }
            Msg::WorkspaceSwipe(on) => {
                if on != self.state.workspace_swipe {
                    self.state.workspace_swipe = on;
                    ctx.set_in_object(mt::SETTINGS_KEY, "workspaceSwipe", json!(on));
                    return apply_hypr(mt::eval_workspace_swipe(on), "workspace_swipe");
                }
            }
            Msg::PreserveSplit(on) => {
                if on != self.state.preserve_split {
                    self.state.preserve_split = on;
                    ctx.set_in_object(mt::SETTINGS_KEY, "preserveSplit", json!(on));
                    return apply_hypr(mt::eval_preserve_split(on), "preserve_split");
                }
            }
            Msg::ForceSplit(i) => {
                if i < mt::FORCE_SPLIT_LABELS.len() && i != self.state.force_split {
                    self.state.force_split = i;
                    ctx.set_in_object(mt::SETTINGS_KEY, "forceSplit", json!(i));
                    return apply_hypr(mt::eval_force_split(i), "force_split");
                }
            }
            Msg::DimSpecial(pct) => {
                let dim = mt::dim_special_from_percent(pct);
                if (dim - self.state.dim_special).abs() > 1e-6 {
                    self.state.dim_special = dim;
                    ctx.set_in_object(mt::SETTINGS_KEY, "dimSpecial", json!(dim));
                    return apply_hypr(mt::eval_dim_special(dim), "dim_special");
                }
            }
            Msg::SetPinned(cls, want) => {
                if cls.is_empty() {
                    return Task::none();
                }
                let current = ctx.store.strings(mt::PINNED_APPS_KEY);
                let next = mt::set_pinned(&current, &cls, want);
                if next != current {
                    ctx.set(mt::PINNED_APPS_KEY, json!(next));
                }
                let key = cls.to_lowercase();
                self.icons.entry(key.clone()).or_insert_with(|| crate::icons::app_icon(&key));
                if let Some((_, existing)) = self.pending_pins.iter_mut().find(|(c, _)| c == &cls) {
                    *existing = want;
                } else {
                    self.pending_pins.push((cls, want));
                }
                self.pin_gen += 1;
                let generation = self.pin_gen;
                return Task::future(async move {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Msg::ApplyPins(generation)
                });
            }
            Msg::ApplyPins(generation) => {
                if generation != self.pin_gen {
                    return Task::none();
                }
                let pending = std::mem::take(&mut self.pending_pins);
                if pending.is_empty() {
                    return Task::none();
                }
                // Reload Hyprland first so pinned.lua re-reads settings.json
                // and rebuilds its rules, then pin/unpin already-open windows.
                return Task::future(async move {
                    hypr_send("reload", "reload").await;
                    for (cls, want) in pending {
                        let req = mt::pin_eval_request(&cls, want);
                        hypr_send(&req, "eval pin").await;
                    }
                    Msg::Done
                });
            }
            Msg::Done => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let store = &ctx.store;

        // ---- TOPBAR & DYNAMIC ISLAND (live settings read by lume-bar via inotify)
        let cur_bar_style = store.str("topbar_style", "glass");
        let bar_style_idx = TOPBAR_STYLE_KEYS
            .iter()
            .position(|&k| k.eq_ignore_ascii_case(cur_bar_style))
            .unwrap_or(1);
        let cur_tahoe_ink = store.str("topbar_tahoe_ink", "auto");
        let tahoe_ink_idx = TAHOE_INK_KEYS
            .iter()
            .position(|&k| k.eq_ignore_ascii_case(cur_tahoe_ink))
            .unwrap_or(0);
        let tahoe_scrim = store.bool("topbar_tahoe_scrim", false);
        let tahoe_scrim_opacity = self
            .topbar_scrim_opacity
            .unwrap_or(store.f64("topbar_tahoe_scrim_opacity", 0.22).clamp(0.04, 0.75) as f32);
        let topbar_border = store.bool("topbar_border", true);
        let topbar_radius = self.topbar_radius.unwrap_or(store.f64("topbar_radius", 11.0).clamp(6.0, 16.0) as f32);
        let topbar_margin = self.topbar_margin.unwrap_or(store.f64("topbar_margin", 6.0).clamp(0.0, 16.0) as f32);

        let bar_select = crate::widgets::select(&self.topbar_style_labels, Some(bar_style_idx), Msg::TopbarStyle, look);
        let island_btn = crate::widgets::small_button("Configure", Some(Msg::OpenIslandSettings), look);

        let mut topbar_rows: Vec<Element<'a, Msg>> = vec![
            row(
                "Topbar style",
                Some("Choose Tahoe bar-less, frosted glass, separated islands, floating or solid".into()),
                bar_select,
                look,
            ),
            row(
                "Dynamic Island",
                Some("Toggle visibility, Obsidian appearance, spring physics, orbs and modules".into()),
                island_btn,
                look,
            ),
        ];
        if cur_bar_style.eq_ignore_ascii_case("transparent") {
            let ink_select =
                crate::widgets::select(&self.tahoe_ink_labels, Some(tahoe_ink_idx), Msg::TahoeInk, look);
            topbar_rows.push(row(
                "Tahoe text & icon ink",
                Some("Auto adapts to the top band of your current wallpaper".into()),
                ink_select,
                look,
            ));
            topbar_rows.push(switch_row(
                "Top gradient scrim",
                Some("Subtle readability fade behind transparent topbar items".into()),
                tahoe_scrim,
                |on| Msg::TopbarBool("topbar_tahoe_scrim", on),
                look,
            ));
            if tahoe_scrim {
                let scrim_pct = (tahoe_scrim_opacity * 100.0).round().clamp(4.0, 75.0);
                topbar_rows.push(crate::widgets::slider_row(
                    "Scrim intensity",
                    Some("Adjust how strong the top gradient fade is over the wallpaper".into()),
                    format!("{}%", scrim_pct as i32),
                    crate::widgets::slider(
                        4.0..=75.0,
                        scrim_pct,
                        1.0,
                        Msg::TopbarScrimOpacity,
                        Some(Msg::TopbarScrimOpacityDone),
                        look,
                    ),
                    0.0,
                    look,
                ));
            }
        }
        if matches!(cur_bar_style, "islands" | "multi_islands" | "floating") {
            let rad_col = crate::widgets::slider_column(
                "Corner radius",
                format!("{} px", topbar_radius.round() as i32),
                crate::widgets::slider(
                    6.0..=16.0,
                    topbar_radius,
                    1.0,
                    Msg::TopbarRadius,
                    Some(Msg::TopbarRadiusDone),
                    look,
                ),
                "6 px",
                "16 px",
                look,
            );
            let mar_col = crate::widgets::slider_column(
                "Side margin",
                format!("{} px", topbar_margin.round() as i32),
                crate::widgets::slider(
                    0.0..=16.0,
                    topbar_margin,
                    1.0,
                    Msg::TopbarMargin,
                    Some(Msg::TopbarMarginDone),
                    look,
                ),
                "0 px",
                "16 px",
                look,
            );
            topbar_rows.push(crate::widgets::slider_pair_row(rad_col, mar_col));
        }
        if matches!(cur_bar_style, "glass" | "solid" | "floating") {
            topbar_rows.push(switch_row(
                "Bottom hairline border",
                Some("Crisp 1 px rule separating the bar from the desktop".into()),
                topbar_border,
                |on| Msg::TopbarBool("topbar_border", on),
                look,
            ));
        }
        let topbar_card = card(topbar_rows, look);

        let topbar_modules_card = card(
            vec![
                switch_row(
                    "Focused app name",
                    Some("Show the active application emblem and title on the left".into()),
                    store.bool("topbar_show_app", true),
                    |on| Msg::TopbarBool("topbar_show_app", on),
                    look,
                ),
                switch_row(
                    "System tray icons",
                    Some("Show background app status icons on the right".into()),
                    store.bool("topbar_show_tray", true),
                    |on| Msg::TopbarBool("topbar_show_tray", on),
                    look,
                ),
                switch_row(
                    "Battery percentage",
                    Some("Display numeric charge beside the battery glyph".into()),
                    store.bool("topbar_battery_pct", true),
                    |on| Msg::TopbarBool("topbar_battery_pct", on),
                    look,
                ),
                switch_row(
                    "Date in clock",
                    Some("Show weekday and day before the current time".into()),
                    store.bool("topbar_clock_date", true),
                    |on| Msg::TopbarBool("topbar_clock_date", on),
                    look,
                ),
                switch_row(
                    "Seconds in clock",
                    Some("Display live seconds in the topbar clock".into()),
                    store.bool("topbar_clock_seconds", false),
                    |on| Msg::TopbarBool("topbar_clock_seconds", on),
                    look,
                ),
            ],
            look,
        );

        // ---- DOCK (live settings read by lume-bar's Dock overlay)
        let dock_enabled = store.bool("dock_enabled", true);
        let dock_autohide = store.bool("dock_autohide", true);
        let dock_autohide_tiled_only = store.bool("dock_autohide_tiled_only", false);
        let dock_autohide_tiled_rule =
            lume_shell_core::dock::AutohideTiledRule::from_key(store.str("dock_autohide_tiled_rule", "at_least_1"));
        let dock_click_min = store.bool("dock_click_minimize", true);
        let dock_magnify = store.bool("dock_magnify", true);
        let dock_size = self.dock_size.unwrap_or(store.f64("dock_icon_size", 48.0).clamp(36.0, 64.0) as f32);
        let dock_mag_pct =
            self.dock_mag.unwrap_or((store.f64("dock_magnify_scale", 0.7).clamp(0.1, 1.0) * 100.0).round() as f32);
        let dock_preview = self.dock_preview.unwrap_or(
            store
                .f64("dock_preview_size", f64::from(lume_shell_core::dock::PREVIEW_SIZE_DEFAULT))
                .clamp(
                    f64::from(lume_shell_core::dock::PREVIEW_SIZE_MIN),
                    f64::from(lume_shell_core::dock::PREVIEW_SIZE_MAX),
                ) as f32,
        );

        let mut dock_rows: Vec<Element<'a, Msg>> = vec![switch_row(
            "Show Dock",
            Some("Floating application dock along the bottom edge".into()),
            dock_enabled,
            Msg::DockEnabled,
            look,
        )];
        if dock_enabled {
            dock_rows.push(switch_row(
                "Automatically hide and show the Dock",
                Some("Slide away when not in use; reveal when the pointer hits the bottom edge".into()),
                dock_autohide,
                Msg::DockAutohide,
                look,
            ));
            if dock_autohide {
                dock_rows.push(switch_row(
                    "Keep visible without tiled windows",
                    Some("Only auto-hide the Dock when tiled windows match the rule below".into()),
                    dock_autohide_tiled_only,
                    Msg::DockAutohideTiledOnly,
                    look,
                ));
                if dock_autohide_tiled_only {
                    let rule_select: Element<'a, Msg> = crate::widgets::select(
                        &self.autohide_tiled_labels,
                        Some(dock_autohide_tiled_rule.index()),
                        Msg::DockAutohideTiledRule,
                        look,
                    );
                    dock_rows.push(row("Hide Dock when", None, rule_select, look));
                }
            }
            dock_rows.push(switch_row(
                "Click focused app to minimize",
                Some("Clicking the active application in the Dock minimizes its window".into()),
                dock_click_min,
                Msg::DockClickMinimize,
                look,
            ));
            let size_col = crate::widgets::slider_column(
                "Icon size",
                format!("{} px", dock_size.round() as i32),
                crate::widgets::slider(36.0..=64.0, dock_size, 2.0, Msg::DockIconSize, Some(Msg::DockIconSizeDone), look),
                "Small",
                "Large",
                look,
            );
            if dock_magnify {
                let mag_col = crate::widgets::slider_column(
                    "Magnification",
                    format!("{}%", dock_mag_pct.round() as i32),
                    crate::widgets::slider(
                        10.0..=100.0,
                        dock_mag_pct,
                        5.0,
                        Msg::DockMagnifyScale,
                        Some(Msg::DockMagnifyScaleDone),
                        look,
                    ),
                    "Subtle",
                    "Large",
                    look,
                );
                dock_rows.push(crate::widgets::slider_pair_row(size_col, mag_col));
            } else {
                dock_rows.push(crate::widgets::slider_row(
                    "Icon size",
                    Some("Base icon size at rest".into()),
                    format!("{} px", dock_size.round() as i32),
                    crate::widgets::slider(
                        36.0..=64.0,
                        dock_size,
                        2.0,
                        Msg::DockIconSize,
                        Some(Msg::DockIconSizeDone),
                        look,
                    ),
                    0.0,
                    look,
                ));
            }
            dock_rows.push(switch_row(
                "Magnification on hover",
                Some("Enlarge icons smoothly as the pointer passes across the Dock".into()),
                dock_magnify,
                Msg::DockMagnify,
                look,
            ));
            dock_rows.push(crate::widgets::slider_row(
                "Window preview size",
                Some("Thumbnail height when hovering running apps in the Dock".into()),
                format!("{} px", dock_preview.round() as i32),
                crate::widgets::slider(
                    lume_shell_core::dock::PREVIEW_SIZE_MIN..=lume_shell_core::dock::PREVIEW_SIZE_MAX,
                    dock_preview,
                    20.0,
                    Msg::DockPreviewSize,
                    Some(Msg::DockPreviewSizeDone),
                    look,
                ),
                0.0,
                look,
            ));
        }
        let dock_card = card(dock_rows, look);

        // ---- WORKSPACES
        let limit_stepper = stepper(
            self.state.workspace_limit as f32,
            mt::WORKSPACE_LIMIT_MIN as f32..=mt::WORKSPACE_LIMIT_MAX as f32,
            1.0,
            Msg::WorkspaceLimit,
            look,
        );
        let workspaces_card = card(
            vec![
                row("Number of workspaces", None, limit_stepper, look),
                switch_row(
                    "Workspace swipe",
                    Some("Swipe between workspaces with three fingers".into()),
                    self.state.workspace_swipe,
                    Msg::WorkspaceSwipe,
                    look,
                ),
            ],
            look,
        );

        // ---- LAYOUT
        let force_select: Element<'a, Msg> =
            crate::widgets::select(&self.force_split_labels, Some(self.state.force_split), Msg::ForceSplit, look);
        let layout_card = card(
            vec![
                switch_row(
                    "Preserve split",
                    Some("Remember split direction when resizing windows".into()),
                    self.state.preserve_split,
                    Msg::PreserveSplit,
                    look,
                ),
                row("Force split direction", None, force_select, look),
            ],
            look,
        );

        // ---- ALWAYS ON EVERY WORKSPACE
        let pinned = ctx.store.strings(mt::PINNED_APPS_KEY);
        let candidates = mt::pin_candidates(&pinned, &self.state.open_classes);
        let n = candidates.len();
        let mut pin_col = widget::column::with_capacity(n * 2 + 1).push(
            widget::container(text::<Msg>(
                "These apps open floating and stay visible on every workspace of their monitor. Super+Y pins or unpins the focused window.",
                11.0,
                look.fg_subtle,
                Weight::Normal,
            ))
            .padding([0, 0, 4, 0]),
        );
        for (i, cls) in candidates.into_iter().enumerate() {
            let is_pinned = pinned.iter().any(|p| p == &cls);
            let cls_for_switch = cls.clone();
            let cls_for_row = cls.clone();
            let item = widget::row::with_children(vec![
                widget::icon::icon(self.icon_for(&cls)).size(20).into(),
                widget::container(text::<Msg>(cls, 13.0, look.fg, Weight::Normal).wrapping(Wrapping::None))
                    .width(Length::Fill)
                    .clip(true)
                    .into(),
                switch(is_pinned, move |want| Msg::SetPinned(cls_for_switch.clone(), want), look),
            ])
            .spacing(12)
            .align_y(Alignment::Center);
            let bottom = if i + 1 < n { 8 } else { 0 };
            pin_col = pin_col.push(
                widget::mouse_area(widget::container(item).padding([8, 0, bottom, 0]).width(Length::Fill))
                    .on_press(Msg::SetPinned(cls_for_row, !is_pinned)),
            );
            if i + 1 < n {
                pin_col = pin_col.push(fill(look.row_divider, Length::Fill, 1));
            }
        }
        let pin_card = crate::widgets::card_pad(pin_col.width(Length::Fill), 14.0, look);

        // ---- SCRATCHPAD
        let dim_stepper = stepper(
            mt::dim_special_percent(self.state.dim_special) as f32,
            0.0..=100.0,
            5.0,
            Msg::DimSpecial,
            look,
        )
        .suffix("%");
        let scratchpad_card = card(vec![row("Special workspace opacity", None, dim_stepper, look)], look);

        let mut blocks: Vec<Element<'a, Msg>> = vec![
            crate::widgets::group_flush("TOPBAR", topbar_card, look),
            group("TOPBAR MODULES", topbar_modules_card, look),
            group("DOCK", dock_card, look),
        ];
        if dock_enabled {
            let mut dock_cfg = DockConfig::from_store(store);
            if let Some((a, b)) = self.dock_edge_drag {
                dock_cfg.edge_handle_a = a;
                dock_cfg.edge_handle_b = b;
            }
            if let Some(dwell) = self.dock_edge_dwell {
                dock_cfg.edge_dwell_ms = dwell.round().clamp(30.0, 260.0) as u32;
            }
            blocks.push(group(
                "INTERACTIVE MULTI-MONITOR DOCK & EDGE ZONES",
                self.dock_topology_card(&dock_cfg, look),
                look,
            ));
            blocks.push(group(
                "DOCK PLACEMENT & DISPLAYS",
                self.dock_placement_card(&dock_cfg, look),
                look,
            ));
            blocks.push(group(
                "SHARED BOTTOM EDGE BEHAVIOR",
                self.dock_edge_card(&dock_cfg, look),
                look,
            ));
        }
        blocks.extend([
            group("WORKSPACES", workspaces_card, look),
            group("LAYOUT", layout_card, look),
            group("ALWAYS ON EVERY WORKSPACE", pin_card, look),
            group("SCRATCHPAD", scratchpad_card, look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ]);
        page(blocks)
    }

    // -------------------------------------------------------------------------
    // Multi-Monitor Dock & Shared Edge Studio Cards
    // -------------------------------------------------------------------------
    fn dock_topology_card<'a>(&'a self, dock_cfg: &DockConfig, look: &Look) -> Element<'a, Msg> {
        let stacked = stacked_overlap_pct(&self.monitors);
        let active_outputs = dock_outputs_for_config(
            dock_cfg,
            &self.monitors,
            self.monitors.iter().find(|m| m.focused).map(|m| m.name.as_str()),
        );

        let heading = if let Some((ref upper, ref lower, _, _)) = stacked {
            format!("Live Monitor Topology ({upper} over {lower})")
        } else if !self.monitors.is_empty() {
            let names: Vec<&str> = self.monitors.iter().map(|m| m.name.as_str()).collect();
            format!("Live Monitor Topology ({})", names.join(" · "))
        } else {
            "Live Monitor Topology".to_string()
        };

        let subtitle = if stacked.is_some() {
            "Drag the white handles on the shared edge — then hover along the seam to simulate crossing vs. revealing the Dock"
        } else {
            "Live display arrangement from Hyprland showing where the Dock sits on each display"
        };

        let header = widget::column::with_children(vec![
            text::<Msg>(heading, 13.5, look.fg, Weight::Semibold).into(),
            text::<Msg>(subtitle, 11.5, look.fg_subtle, Weight::Normal).into(),
        ])
        .spacing(2)
        .width(Length::Fill);

        let canvas_el: Element<'a, Msg> = Canvas::new(DockTopologyCanvas {
            monitors: self.monitors.clone(),
            dock_cfg: dock_cfg.clone(),
            active_outputs: active_outputs.clone(),
            hover_pct: self.dock_edge_hover_pct,
            dark: look.dark,
            accent: look.accent,
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            card_bg: look.card_bg,
            card_edge: look.card_edge,
            content_bg: look.content_bg,
        })
        .width(Length::Fill)
        .height(Length::Fixed(TOPOLOGY_CANVAS_H))
        .into();

        let stage_edge = look.card_edge;
        let stage_frame = container(canvas_el)
            .width(Length::Fill)
            .height(Length::Fixed(TOPOLOGY_CANVAS_H))
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    border: Border {
                        radius: 12.0.into(),
                        width: 1.0,
                        color: stage_edge,
                    },
                    ..Default::default()
                }
            })));

        // Simulation readout banner
        let sim_banner = self.dock_sim_banner(dock_cfg, &active_outputs, stacked.as_ref(), look);

        // 5 One-Click Shared Edge Presets (two tidy rows: 3 + 2 chips)
        let edge_active = stacked.as_ref().is_some_and(|(upper, _, _, _)| {
            active_outputs.iter().any(|o| o == upper)
                && dock_position_for(dock_cfg, &self.monitors, upper) == DockPosition::Bottom
                && dock_cfg.split_edge
        });

        let a = dock_cfg.edge_handle_a.min(dock_cfg.edge_handle_b).round();
        let b = dock_cfg.edge_handle_a.max(dock_cfg.edge_handle_b).round();

        let mk_chip = |preset: EdgePreset| -> Element<'a, Msg> {
            let (pa, pb, pinside) = preset.bounds(&self.monitors);
            let active = edge_active
                && (a - pa).abs() <= 1.0
                && (b - pb).abs() <= 1.0
                && dock_cfg.edge_dock_inside == pinside;
            let accent = look.accent;
            let bg = if active { accent } else { look.content_bg };
            let hover_bg = if active { accent } else { look.control_hover };
            let fg_c = if active { Color::WHITE } else { look.fg };
            let edge_c = if active { Color::TRANSPARENT } else { look.card_edge };

            let mk = move |fill_c: Color, border_c: Color| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(fill_c));
                s.border_radius = 9.0.into();
                s.border_width = 1.0;
                s.border_color = border_c;
                s.text_color = Some(fg_c);
                s
            };
            let on_press = if dock_cfg.split_edge {
                Some(Msg::DockEdgePreset(preset))
            } else {
                None
            };
            widget::button::custom(
                container(
                    text::<Msg>(
                        preset.label(),
                        11.5,
                        if on_press.is_some() {
                            fg_c
                        } else {
                            Color { a: fg_c.a * 0.45, ..fg_c }
                        },
                        if active { Weight::Semibold } else { Weight::Medium },
                    )
                    .wrapping(Wrapping::None),
                )
                .width(Length::Fill)
                .height(29.0)
                .padding([0, 10])
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center),
            )
            .width(Length::FillPortion(1))
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| mk(bg, edge_c)),
                disabled: Box::new(move |_| mk(bg, edge_c)),
                hovered: Box::new(move |_, _| mk(hover_bg, accent)),
                pressed: Box::new(move |_, _| mk(hover_bg, accent)),
            })
            .on_press_maybe(on_press)
            .into()
        };

        let presets_row1 = widget::row::with_children(vec![
            mk_chip(EdgePreset::CenterDock),
            mk_chip(EdgePreset::CenterPass),
            mk_chip(EdgePreset::LeftDock),
        ])
        .spacing(6)
        .width(Length::Fill);

        let presets_row2 = widget::row::with_children(vec![
            mk_chip(EdgePreset::RightDock),
            mk_chip(EdgePreset::NonOverlap),
        ])
        .spacing(6)
        .width(Length::Fill);

        let presets_col = widget::column::with_children(vec![
            text::<Msg>("SHARED EDGE ZONE PRESETS", 10.5, look.fg_subtle, Weight::Semibold).into(),
            presets_row1.into(),
            presets_row2.into(),
        ])
        .spacing(6)
        .width(Length::Fill);

        // Legend row
        let leg_dot = |color: Color| -> Element<'a, Msg> {
            widgets::plain(
                widget::Space::new(),
                color,
                Border { radius: 3.0.into(), ..Default::default() },
            )
            .width(10.0)
            .height(10.0)
            .into()
        };
        let lower_name = stacked
            .as_ref()
            .map(|(_, l, _, _)| l.as_str())
            .unwrap_or("lower display");
        let legend_bg = look.content_bg;
        let legend_bar = container(
            widget::row::with_children(vec![
                widget::row::with_children(vec![
                    leg_dot(Color::from_rgb8(0x25, 0x63, 0xEB)),
                    text::<Msg>("Dock Trigger Zone", 11.5, look.fg, Weight::Semibold).into(),
                    text::<Msg>("— reveals Dock", 11.5, look.fg_subtle, Weight::Normal).into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
                widget::row::with_children(vec![
                    leg_dot(Color::from_rgb8(0x16, 0xA3, 0x4A)),
                    text::<Msg>("Pass-Through Zone", 11.5, look.fg, Weight::Semibold).into(),
                    text::<Msg>(
                        format!("— crosses freely to {lower_name}"),
                        11.5,
                        look.fg_subtle,
                        Weight::Normal,
                    )
                    .into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            ])
            .spacing(16)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([10, 14])
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(legend_bg)),
                ..Default::default()
            }
        })));

        let top_pad = container(
            widget::column::with_children(vec![
                header.into(),
                stage_frame.into(),
                sim_banner,
                presets_col.into(),
            ])
            .spacing(10)
            .width(Length::Fill),
        )
        .padding(14)
        .width(Length::Fill);

        card_flush(
            widget::column::with_children(vec![
                top_pad.into(),
                fill(look.row_divider, Length::Fill, 1),
                legend_bar.into(),
            ])
            .width(Length::Fill),
            look,
        )
    }

    fn dock_sim_banner<'a>(
        &'a self,
        dock_cfg: &DockConfig,
        active_outputs: &[String],
        stacked: Option<&(String, String, f32, f32)>,
        look: &Look,
    ) -> Element<'a, Msg> {
        let a = dock_cfg.edge_handle_a.min(dock_cfg.edge_handle_b).round();
        let b = dock_cfg.edge_handle_a.max(dock_cfg.edge_handle_b).round();

        let (badge_text, badge_color, desc, readout) = if let Some((upper, lower, ov_start, ov_end)) = stacked {
            let show_upper = active_outputs.iter().any(|o| o == upper);
            let pos = dock_position_for(dock_cfg, &self.monitors, upper);
            let upper_w = self
                .monitors
                .iter()
                .find(|m| &m.name == upper)
                .map(|m| m.logical_size().0)
                .unwrap_or(1920.0);

            if !show_upper {
                (
                    "Pass-Through".to_string(),
                    Color::from_rgb8(0x16, 0xA3, 0x4A),
                    format!("Dock disabled on {upper} — 100% of bottom edge crosses freely to {lower}."),
                    "100% Pass".to_string(),
                )
            } else if pos.is_vertical() {
                (
                    "Sidebar Mode".to_string(),
                    Color::from_rgb8(0xD9, 0x77, 0x06),
                    format!("{upper} Dock sits on the {} — 100% of bottom edge crosses freely to {lower}.", pos.as_key()),
                    "100% Pass".to_string(),
                )
            } else if !dock_cfg.split_edge {
                (
                    "Full Edge".to_string(),
                    Color::from_rgb8(0xD9, 0x77, 0x06),
                    format!("Split edge disabled — entire bottom edge of {upper} summons the Dock."),
                    "0%–100%".to_string(),
                )
            } else {
                let px_span = ((b - a) / 100.0 * upper_w).round() as i32;
                let range_str = if dock_cfg.edge_dock_inside {
                    format!("Dock {}%–{}% ({px_span} px)", a as i32, b as i32)
                } else {
                    format!("Pass {}%–{}% ({px_span} px)", a as i32, b as i32)
                };
                if let Some(pct) = self.dock_edge_hover_pct {
                    let x_px = (pct / 100.0) * upper_w;
                    let spans = dock_trigger_spans(dock_cfg, &self.monitors, upper, upper_w);
                    let in_dock = spans.iter().any(|&(s, e)| x_px >= s && x_px <= e);
                    let in_overlap = pct >= *ov_start && pct <= *ov_end;
                    if in_dock {
                        (
                            format!("Dock Trigger · {}%", pct.round() as i32),
                            look.accent,
                            format!("Cursor at {}% catches pointer & reveals {upper} Dock.", pct.round() as i32),
                            range_str,
                        )
                    } else if in_overlap {
                        (
                            format!("Pass → {lower} · {}%", pct.round() as i32),
                            Color::from_rgb8(0x16, 0xA3, 0x4A),
                            format!("Cursor at {}% crosses straight down into {lower}.", pct.round() as i32),
                            range_str,
                        )
                    } else {
                        (
                            format!("Edge Free · {}%", pct.round() as i32),
                            Color::from_rgb8(0x16, 0xA3, 0x4A),
                            format!("Cursor at {}% is outside {lower} overlap (stops naturally).", pct.round() as i32),
                            range_str,
                        )
                    }
                } else {
                    (
                        "Ready".to_string(),
                        look.accent,
                        format!("Hover across the seam between {upper} and {lower} to simulate cursor behavior."),
                        range_str,
                    )
                }
            }
        } else {
            (
                "Active".to_string(),
                look.accent,
                "No vertically stacked monitors detected — bottom edge behaves as a single Dock edge.".to_string(),
                if dock_cfg.edge_dock_inside {
                    format!("Dock {}%–{}%", a as i32, b as i32)
                } else {
                    format!("Pass {}%–{}%", a as i32, b as i32)
                },
            )
        };

        let pill_bg = Color {
            a: if look.dark { 0.22 } else { 0.13 },
            ..badge_color
        };
        let pill = container(
            text::<Msg>(badge_text, 10.5, badge_color, Weight::Bold).wrapping(Wrapping::None),
        )
        .padding([3, 9])
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(pill_bg)),
                border: Border { radius: 99.0.into(), ..Default::default() },
                ..Default::default()
            }
        })));

        let bg = look.content_bg;
        let edge = look.card_edge;
        container(
            widget::row::with_children(vec![
                pill.into(),
                container(
                    text::<Msg>(desc, 11.5, look.fg, Weight::Normal).wrapping(Wrapping::WordOrGlyph),
                )
                .width(Length::Fill)
                .into(),
                widget::text(readout)
                    .size(11.0)
                    .font(Font::MONOSPACE)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border {
                    radius: 10.0.into(),
                    width: 1.0,
                    color: edge,
                },
                ..Default::default()
            }
        })))
        .into()
    }

    fn dock_placement_card<'a>(&'a self, dock_cfg: &DockConfig, look: &Look) -> Element<'a, Msg> {
        let mode_select = select(
            &self.dock_display_mode_labels,
            Some(dock_cfg.display_mode.index()),
            Msg::DockDisplayMode,
            look,
        );

        let mut rows: Vec<Element<'a, Msg>> = vec![row(
            "Show Dock on",
            Some("Display the Dock on every monitor, only the primary, follow focus, or pin to one display".into()),
            mode_select,
            look,
        )];

        if dock_cfg.display_mode == DockDisplayMode::Specific {
            let sel_idx = self
                .specific_display_names
                .iter()
                .position(|n| n == &dock_cfg.specific_display)
                .or_else(|| {
                    primary_monitor_name(&self.monitors)
                        .and_then(|p| self.specific_display_names.iter().position(|n| n == p))
                })
                .or_else(|| (!self.specific_display_names.is_empty()).then_some(0));
            let target_select = select(
                &self.specific_display_labels,
                sel_idx,
                Msg::DockSpecificDisplay,
                look,
            );
            rows.push(row(
                "Target display",
                Some("Lock the Dock strictly to this output".into()),
                target_select,
                look,
            ));
        }

        // Tall 34 px squircle segmented control for Primary display Dock position
        let pos_seg = dock_position_segmented(
            &[
                (DockPosition::Bottom, "Bottom"),
                (DockPosition::Left, "Left Sidebar"),
                (DockPosition::Right, "Right Sidebar"),
            ],
            dock_cfg.primary_position,
            Msg::DockPrimaryPosition,
            look,
        );
        rows.push(row(
            "Primary display Dock position",
            Some("Choose Bottom or turn the primary Dock into a vertical Sidebar when a display sits below it".into()),
            container(pos_seg).width(Length::Fixed(300.0)),
            look,
        ));

        rows.push(switch_row(
            "Auto-switch to Sidebar when a display sits below",
            Some("Automatically move the upper monitor's Dock to a vertical sidebar while another monitor is stacked underneath".into()),
            dock_cfg.auto_sidebar_below,
            Msg::DockAutoSidebarBelow,
            look,
        ));

        if dock_cfg.auto_sidebar_below {
            let side_seg = dock_position_segmented(
                &[
                    (DockPosition::Left, "Left Sidebar"),
                    (DockPosition::Right, "Right Sidebar"),
                ],
                dock_cfg.auto_sidebar_side,
                Msg::DockAutoSidebarSide,
                look,
            );
            rows.push(row(
                "Auto-sidebar edge",
                Some("Preferred vertical edge when a display sits directly underneath".into()),
                container(side_seg).width(Length::Fixed(220.0)),
                look,
            ));
        }

        card(rows, look)
    }

    fn dock_edge_card<'a>(&'a self, dock_cfg: &DockConfig, look: &Look) -> Element<'a, Msg> {
        let dwell_ms = dock_cfg.edge_dwell_ms as f32;
        let barrier_select = select(
            &self.dock_barrier_labels,
            Some(dock_cfg.edge_barrier.index()),
            Msg::DockEdgeBarrier,
            look,
        );
        card(
            vec![
                switch_row(
                    "Split bottom edge into Dock & Pass-Through zones",
                    Some("Reserve part of an upper display's bottom edge to cross downward and another part to summon the Dock".into()),
                    dock_cfg.split_edge,
                    Msg::DockSplitEdge,
                    look,
                ),
                slider_row(
                    "Dock zone dwell time",
                    Some("How long the pointer rests in the blue zone before the Dock slides up".into()),
                    format!("{} ms", dwell_ms.round() as u32),
                    slider(
                        30.0..=260.0,
                        dwell_ms,
                        10.0,
                        Msg::DockEdgeDwell,
                        Some(Msg::DockEdgeDwellDone),
                        look,
                    ),
                    0.0,
                    look,
                ),
                row(
                    "Soft edge barrier in Dock zone",
                    Some("Catch slow cursor movement inside the blue Dock zone so it doesn't slip downward; a brisk push still crosses".into()),
                    barrier_select,
                    look,
                ),
            ],
            look,
        )
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

fn dock_position_segmented<'a>(
    options: &[(DockPosition, &'static str)],
    current: DockPosition,
    on_pick: impl Fn(DockPosition) -> Msg + Copy + 'static,
    look: &Look,
) -> Element<'a, Msg> {
    let dark = look.dark;
    let items: Vec<Element<'a, Msg>> = options
        .iter()
        .map(|&(pos, caption)| {
            let active = current == pos;
            let bg = if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.13)
            } else {
                Color::WHITE
            };
            let hover = look.control_hover;
            let edge = look.card_edge;
            let fg = if active { look.fg } else { look.fg_subtle };
            let fg_active = look.fg;

            let mk = move |hovered: bool| {
                let mut s = widget::button::Style::new();
                s.border_radius = 8.5.into();
                s.background = if active {
                    Some(Background::Color(bg))
                } else if hovered {
                    Some(Background::Color(hover))
                } else {
                    None
                };
                if active {
                    s.border_width = 1.0;
                    s.border_color = edge;
                }
                s.text_color = Some(if active || hovered { fg_active } else { fg });
                s
            };

            widget::button::custom(
                container(
                    text::<Msg>(
                        caption,
                        12.0,
                        fg,
                        if active { Weight::Semibold } else { Weight::Medium },
                    )
                    .wrapping(Wrapping::None),
                )
                .width(Length::Fill)
                .height(34.0)
                .padding([0, 8])
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center),
            )
            .width(Length::FillPortion(1))
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| mk(false)),
                disabled: Box::new(move |_| mk(false)),
                hovered: Box::new(move |_, _| mk(true)),
                pressed: Box::new(move |_, _| mk(true)),
            })
            .on_press(on_pick(pos))
            .into()
        })
        .collect();

    let track_bg = look.search_bg;
    let track_edge = look.card_edge;
    container(
        widget::row::with_children(items)
            .spacing(3)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding(3)
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(track_bg)),
            border: Border {
                radius: RADIUS_SQUIRCLE.into(),
                width: 1.0,
                color: track_edge,
            },
            ..Default::default()
        }
    })))
    .into()
}

// =============================================================================
// Interactive Multi-Monitor Dock & Shared Edge Canvas
// =============================================================================

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    Path::rounded_rectangle(Point::new(x, y), Size::new(w.max(0.5), h.max(0.5)), Radius::from(r))
}

struct DockTopologyCanvas {
    monitors: Vec<hypr::Monitor>,
    dock_cfg: DockConfig,
    active_outputs: Vec<String>,
    hover_pct: Option<f32>,
    dark: bool,
    accent: Color,
    fg: Color,
    fg_subtle: Color,
    card_bg: Color,
    card_edge: Color,
    content_bg: Color,
}

struct SeamGeometry {
    upper_name: String,
    lower_name: String,
    upper_logical_w: f32,
    overlap_start_pct: f32,
    overlap_end_pct: f32,
    x: f32,
    y: f32,
    width: f32,
}

impl DockTopologyCanvas {
    fn monitor_rects(&self, size: Size) -> Vec<(&hypr::Monitor, Rectangle)> {
        if self.monitors.is_empty() {
            return Vec::new();
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for m in &self.monitors {
            let (mw, mh) = m.logical_size();
            min_x = min_x.min(m.x as f32);
            min_y = min_y.min(m.y as f32);
            max_x = max_x.max(m.x as f32 + mw);
            max_y = max_y.max(m.y as f32 + mh);
        }
        let span_w = (max_x - min_x).max(1.0);
        let span_h = (max_y - min_y).max(1.0);
        let pad_x = 22.0;
        let pad_y = 18.0;
        let avail_w = (size.width - pad_x * 2.0).max(40.0);
        let avail_h = (size.height - pad_y * 2.0).max(40.0);
        let scale = (avail_w / span_w).min(avail_h / span_h);
        let used_w = span_w * scale;
        let used_h = span_h * scale;
        let ox = (size.width - used_w) * 0.5;
        let oy = (size.height - used_h) * 0.5;

        self.monitors
            .iter()
            .map(|m| {
                let (mw, mh) = m.logical_size();
                let rx = ox + (m.x as f32 - min_x) * scale;
                let ry = oy + (m.y as f32 - min_y) * scale;
                (m, Rectangle::new(Point::new(rx, ry), Size::new(mw * scale, mh * scale)))
            })
            .collect()
    }

    fn active_seam(&self, size: Size) -> Option<SeamGeometry> {
        if !self.dock_cfg.split_edge {
            return None;
        }
        let rects = self.monitor_rects(size);
        let primary = primary_monitor_name(&self.monitors);
        // Prefer primary monitor if it has a monitor below and an active Bottom Dock; else first matching stacked pair.
        let mut candidates: Vec<(&hypr::Monitor, Rectangle)> = rects
            .into_iter()
            .filter(|(m, _)| {
                monitor_below(&self.monitors, &m.name).is_some()
                    && self.active_outputs.iter().any(|o| o == &m.name)
                    && dock_position_for(&self.dock_cfg, &self.monitors, &m.name) == DockPosition::Bottom
            })
            .collect();
        candidates.sort_by_key(|(m, _)| if primary == Some(m.name.as_str()) { 0 } else { 1 });
        let (upper, rect) = candidates.into_iter().next()?;
        let lower = monitor_below(&self.monitors, &upper.name)?;
        let (uw, _) = upper.logical_size();
        let (lw, _) = lower.logical_size();
        let uw = uw.max(1.0);
        let overlap_start_pct = (((lower.x - upper.x) as f32 / uw) * 100.0).clamp(0.0, 100.0);
        let overlap_end_pct = ((((lower.x - upper.x) as f32 + lw) / uw) * 100.0).clamp(0.0, 100.0);
        Some(SeamGeometry {
            upper_name: upper.name.clone(),
            lower_name: lower.name.clone(),
            upper_logical_w: uw,
            overlap_start_pct,
            overlap_end_pct,
            x: rect.x,
            y: rect.y + rect.height,
            width: rect.width.max(1.0),
        })
    }

    fn handle_positions(&self, seam: &SeamGeometry) -> (f32, f32) {
        let a = self.dock_cfg.edge_handle_a.min(self.dock_cfg.edge_handle_b).clamp(0.0, 100.0);
        let b = self.dock_cfg.edge_handle_a.max(self.dock_cfg.edge_handle_b).clamp(0.0, 100.0);
        let xa = seam.x + (a / 100.0) * seam.width;
        let xb = seam.x + (b / 100.0) * seam.width;
        (xa, xb)
    }

    fn hit_handle(&self, seam: &SeamGeometry, local: Point) -> Option<u8> {
        if (local.y - seam.y).abs() > 18.0 {
            return None;
        }
        let (xa, xb) = self.handle_positions(seam);
        let da = (local.x - xa).abs();
        let db = (local.x - xb).abs();
        if da <= 16.0 || db <= 16.0 {
            Some(if da <= db { 0 } else { 1 })
        } else {
            None
        }
    }

    fn hit_seam(&self, seam: &SeamGeometry, local: Point) -> Option<f32> {
        if (local.y - seam.y).abs() <= 16.0 && local.x >= seam.x - 4.0 && local.x <= seam.x + seam.width + 4.0 {
            let pct = (((local.x - seam.x) / seam.width) * 100.0).clamp(0.0, 100.0);
            Some(pct)
        } else {
            None
        }
    }

    fn draw_mini_dock(
        &self,
        frame: &mut Frame<cosmic::Renderer>,
        rect: Rectangle,
        pos: DockPosition,
        peek: bool,
        triggered: bool,
    ) {
        let icon_colors = [
            Color::from_rgb8(0x22, 0xC5, 0x5E),
            Color::from_rgb8(0x3B, 0x82, 0xF6),
            Color::from_rgb8(0x63, 0x66, 0xF1),
            Color::from_rgb8(0xF5, 0x9E, 0x0B),
            Color::from_rgb8(0xEC, 0x48, 0x99),
            Color::from_rgb8(0x14, 0xB8, 0xA6),
        ];
        let alpha = if triggered {
            1.0
        } else if peek {
            0.34
        } else {
            0.92
        };
        let dock_bg = if self.dark {
            Color::from_rgba8(30, 38, 54, 0.92 * alpha)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.90 * alpha)
        };
        let dock_edge = if triggered {
            self.accent
        } else if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.22 * alpha)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.18 * alpha)
        };

        let icon_sz = if triggered { 9.5 } else { 8.5 };
        let gap = 3.5;
        let pad = 4.5;
        let n = icon_colors.len() as f32;

        match pos {
            DockPosition::Bottom => {
                let dw = (n * icon_sz + (n - 1.0) * gap + pad * 2.0).min((rect.width - 14.0).max(32.0));
                let dh = icon_sz + pad * 2.0;
                let dx = rect.x + (rect.width - dw) * 0.5;
                let dy_offset = if triggered {
                    10.0
                } else if peek {
                    4.0
                } else {
                    6.0
                };
                let dy = rect.y + rect.height - dh - dy_offset;

                if triggered {
                    frame.fill(
                        &rounded_rect(dx - 2.0, dy - 2.0, dw + 4.0, dh + 4.0, 9.0),
                        Color { a: 0.28, ..self.accent },
                    );
                }
                frame.fill(&rounded_rect(dx, dy, dw, dh, 7.5), dock_bg);
                frame.stroke(
                    &rounded_rect(dx, dy, dw, dh, 7.5),
                    Stroke::default()
                        .with_color(dock_edge)
                        .with_width(if triggered { 1.6 } else { 1.0 }),
                );
                let step = (dw - pad * 2.0 - icon_sz) / (n - 1.0).max(1.0);
                for (i, c) in icon_colors.into_iter().enumerate() {
                    let ix = dx + pad + i as f32 * step;
                    let iy = dy + pad;
                    frame.fill(
                        &rounded_rect(ix, iy, icon_sz, icon_sz, 2.8),
                        Color { a: alpha, ..c },
                    );
                }
            }
            DockPosition::Left | DockPosition::Right => {
                let dw = icon_sz + pad * 2.0;
                let dh = (n * icon_sz + (n - 1.0) * gap + pad * 2.0).min((rect.height - 22.0).max(32.0));
                let dx = if pos == DockPosition::Left {
                    rect.x + 6.0
                } else {
                    rect.x + rect.width - dw - 6.0
                };
                let dy = rect.y + 10.0 + (rect.height - 10.0 - dh) * 0.5;
                frame.fill(&rounded_rect(dx, dy, dw, dh, 7.5), dock_bg);
                frame.stroke(
                    &rounded_rect(dx, dy, dw, dh, 7.5),
                    Stroke::default().with_color(dock_edge).with_width(1.0),
                );
                let step = (dh - pad * 2.0 - icon_sz) / (n - 1.0).max(1.0);
                for (i, c) in icon_colors.into_iter().enumerate() {
                    let ix = dx + pad;
                    let iy = dy + pad + i as f32 * step;
                    frame.fill(
                        &rounded_rect(ix, iy, icon_sz, icon_sz, 2.8),
                        Color { a: alpha, ..c },
                    );
                }
            }
        }
    }
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for DockTopologyCanvas {
    type State = Option<u8>; // Some(0) = handleA, Some(1) = handleB

    fn update(
        &self,
        dragging: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Msg>> {
        let seam = self.active_seam(bounds.size());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let (Some(seam), Some(pos)) = (seam.as_ref(), cursor.position_over(bounds)) {
                    let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                    if let Some(which) = self.hit_handle(seam, local) {
                        *dragging = Some(which);
                        let pct = (((local.x - seam.x) / seam.width) * 100.0).clamp(0.0, 100.0);
                        return Some(Action::publish(Msg::DockEdgeDrag(which, pct)).and_capture());
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let (Some(which), Some(seam), Some(pos)) = (*dragging, seam.as_ref(), cursor.position()) {
                    let local_x = pos.x - bounds.x;
                    let pct = (((local_x - seam.x) / seam.width) * 100.0).clamp(0.0, 100.0);
                    return Some(Action::publish(Msg::DockEdgeDrag(which, pct)).and_capture());
                }
                if let Some(seam) = seam.as_ref() {
                    if let Some(pos) = cursor.position_over(bounds) {
                        let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                        let next = self.hit_seam(seam, local).map(|p| p.round());
                        let prev = self.hover_pct.map(|p| p.round());
                        if next != prev {
                            return Some(Action::publish(Msg::DockEdgeHover(next)));
                        }
                    } else if self.hover_pct.is_some() {
                        return Some(Action::publish(Msg::DockEdgeHover(None)));
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if dragging.is_none() && self.hover_pct.is_some() {
                    return Some(Action::publish(Msg::DockEdgeHover(None)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if dragging.take().is_some() {
                    return Some(Action::publish(Msg::DockEdgeDragDone).and_capture());
                }
            }
            _ => {}
        }
        None
    }

    fn mouse_interaction(
        &self,
        dragging: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if dragging.is_some() {
            return mouse::Interaction::ResizingHorizontally;
        }
        if let (Some(seam), Some(pos)) = (self.active_seam(bounds.size()), cursor.position_over(bounds)) {
            let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
            if self.hit_handle(&seam, local).is_some() {
                return mouse::Interaction::ResizingHorizontally;
            }
            if self.hit_seam(&seam, local).is_some() {
                return mouse::Interaction::Crosshair;
            }
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        dragging: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;

        // Clean Tahoe blueprint backdrop
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), self.content_bg);
        frame.fill(
            &Path::circle(Point::new(w * 0.5, 0.0), w * 0.42),
            Color { a: if self.dark { 0.12 } else { 0.08 }, ..self.accent },
        );

        let rects = self.monitor_rects(bounds.size());
        if rects.is_empty() {
            frame.fill_text(canvas::Text {
                content: "Waiting for live display topology from Hyprland…".to_string(),
                position: Point::new(w * 0.5, h * 0.5),
                color: self.fg_subtle,
                size: Pixels(12.0),
                font: widgets::font(Weight::Medium),
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
            return vec![frame.into_geometry()];
        }

        let seam = self.active_seam(bounds.size());
        let primary = primary_monitor_name(&self.monitors);

        // Determine live hover simulation state (dock triggered vs pass-through into lower monitor)
        let (dock_triggered_mon, pass_highlighted_mon) = match (&seam, self.hover_pct) {
            (Some(s), Some(pct)) => {
                let x_px = (pct / 100.0) * s.upper_logical_w;
                let spans = dock_trigger_spans(&self.dock_cfg, &self.monitors, &s.upper_name, s.upper_logical_w);
                let in_dock = spans.iter().any(|&(st, en)| x_px >= st && x_px <= en);
                let in_overlap = pct >= s.overlap_start_pct && pct <= s.overlap_end_pct;
                if in_dock {
                    (Some(s.upper_name.as_str()), None)
                } else if in_overlap {
                    (None, Some(s.lower_name.as_str()))
                } else {
                    (None, None)
                }
            }
            _ => (None, None),
        };

        // 1. Draw each monitor box + mini Dock
        for (m, rect) in &rects {
            let is_primary = primary == Some(m.name.as_str());
            let has_dock = self.active_outputs.iter().any(|o| o == &m.name);
            let pos = dock_position_for(&self.dock_cfg, &self.monitors, &m.name);
            let is_dock_triggered = dock_triggered_mon == Some(m.name.as_str());
            let is_pass_target = pass_highlighted_mon == Some(m.name.as_str());
            let is_seam_upper = seam.as_ref().is_some_and(|s| s.upper_name == m.name);

            let mon_grad = if self.dark {
                Linear::new(Point::new(rect.x, rect.y), Point::new(rect.x + rect.width, rect.y + rect.height))
                    .add_stop(0.0, Color::from_rgba8(59, 130, 246, 0.17))
                    .add_stop(1.0, Color::from_rgba8(15, 23, 42, 0.50))
            } else {
                Linear::new(Point::new(rect.x, rect.y), Point::new(rect.x + rect.width, rect.y + rect.height))
                    .add_stop(0.0, Color::from_rgba8(30, 58, 138, 0.13))
                    .add_stop(1.0, Color::from_rgba8(15, 23, 42, 0.05))
            };
            frame.fill(&rounded_rect(rect.x, rect.y, rect.width, rect.height, 10.0), Gradient::Linear(mon_grad));

            // Highlight halo when cursor simulation targets this monitor
            let (border_c, border_w) = if is_dock_triggered {
                (self.accent, 2.0)
            } else if is_pass_target {
                (Color::from_rgb8(0x16, 0xA3, 0x4A), 2.0)
            } else {
                (self.card_edge, 1.3)
            };
            frame.stroke(
                &rounded_rect(rect.x, rect.y, rect.width, rect.height, 10.0),
                Stroke::default().with_color(border_c).with_width(border_w),
            );

            // Thin topbar strip inside monitor
            frame.fill(
                &rounded_rect(rect.x + 1.0, rect.y + 1.0, rect.width - 2.0, 8.5, 4.0),
                if self.dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                } else {
                    Color::from_rgba(0.059, 0.090, 0.165, 0.16)
                },
            );

            // Center text block (Monitor name, resolution, Dock role pill)
            let cx = rect.x + rect.width * 0.5;
            let cy = rect.y + rect.height * 0.44;
            frame.fill_text(canvas::Text {
                content: m.name.clone(),
                position: Point::new(cx, cy - 12.0),
                color: self.fg,
                size: Pixels(12.5),
                font: widgets::font(Weight::Bold),
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
            let (lw, lh) = m.logical_size();
            let res_str = format!("{}×{} @ {:.2}× ({}×{})", m.width, m.height, m.scale, lw.round() as i32, lh.round() as i32);
            frame.fill_text(canvas::Text {
                content: res_str,
                position: Point::new(cx, cy + 3.0),
                color: self.fg_subtle,
                size: Pixels(9.5),
                font: Font::MONOSPACE,
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });

            let tag = if !has_dock {
                if is_primary { "Primary · Dock Off" } else { "Secondary · No Dock" }
            } else {
                match (is_primary, pos) {
                    (true, DockPosition::Bottom) if is_seam_upper => "Primary · Bottom (Split Edge)",
                    (true, DockPosition::Bottom) => "Primary · Dock: Bottom",
                    (true, DockPosition::Left) => "Primary · Left Sidebar",
                    (true, DockPosition::Right) => "Primary · Right Sidebar",
                    (false, DockPosition::Bottom) => "Secondary · Dock: Bottom",
                    (false, DockPosition::Left) => "Secondary · Left Sidebar",
                    (false, DockPosition::Right) => "Secondary · Right Sidebar",
                }
            };
            let tag_w = (tag.len() as f32 * 5.2 + 16.0).min((rect.width - 18.0).max(60.0));
            let tag_h = 16.0;
            let tx = cx - tag_w * 0.5;
            let ty = cy + 12.0;
            let (tag_bg, tag_fg) = if is_primary {
                (Color { a: if self.dark { 0.24 } else { 0.13 }, ..self.accent }, self.accent)
            } else {
                (self.card_bg, self.fg_subtle)
            };
            if ty + tag_h < rect.y + rect.height - 20.0 {
                frame.fill(&rounded_rect(tx, ty, tag_w, tag_h, tag_h * 0.5), tag_bg);
                if !is_primary {
                    frame.stroke(
                        &rounded_rect(tx, ty, tag_w, tag_h, tag_h * 0.5),
                        Stroke::default().with_color(self.card_edge).with_width(0.8),
                    );
                }
                frame.fill_text(canvas::Text {
                    content: tag.to_string(),
                    position: Point::new(cx, ty + tag_h * 0.5),
                    color: tag_fg,
                    size: Pixels(8.8),
                    font: widgets::font(Weight::Semibold),
                    align_x: Horizontal::Center.into(),
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
            }

            // Mini Dock preview inside monitor
            if has_dock {
                let peek = is_seam_upper && !is_dock_triggered;
                self.draw_mini_dock(&mut frame, *rect, pos, peek, is_dock_triggered);
            }
        }

        // 2. Interactive Shared Edge Bar along the stacked seam
        if let Some(s) = seam {
            let track_h = 12.0;
            let track_y = s.y - track_h * 0.5;
            let a_frac = self.dock_cfg.edge_handle_a.min(self.dock_cfg.edge_handle_b).clamp(0.0, 100.0) / 100.0;
            let b_frac = self.dock_cfg.edge_handle_a.max(self.dock_cfg.edge_handle_b).clamp(0.0, 100.0) / 100.0;
            let xa = s.x + a_frac * s.width;
            let xb = s.x + b_frac * s.width;

            let dock_blue = Color::from_rgb8(0x25, 0x63, 0xEB);
            let pass_green = Color::from_rgb8(0x16, 0xA3, 0x4A);
            let (out_c, in_c) = if self.dock_cfg.edge_dock_inside {
                (pass_green, dock_blue)
            } else {
                (dock_blue, pass_green)
            };

            // Full pill base in outer color
            frame.fill(&rounded_rect(s.x, track_y, s.width, track_h, track_h * 0.5), out_c);
            // Inner zone [xa..xb]
            if xb - xa > 1.0 {
                frame.fill(
                    &rounded_rect(xa, track_y, xb - xa, track_h, if a_frac <= 0.01 || b_frac >= 0.99 { track_h * 0.5 } else { 2.0 }),
                    in_c,
                );
            }
            // Crisp track rim
            frame.stroke(
                &rounded_rect(s.x, track_y, s.width, track_h, track_h * 0.5),
                Stroke::default()
                    .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.35))
                    .with_width(1.0),
            );

            // Live cursor indicator dot on seam while hovering
            if let Some(pct) = self.hover_pct {
                let hx = s.x + (pct.clamp(0.0, 100.0) / 100.0) * s.width;
                frame.fill(&Path::circle(Point::new(hx, s.y), 4.5), Color::WHITE);
                frame.stroke(
                    &Path::circle(Point::new(hx, s.y), 4.5),
                    Stroke::default().with_color(Color::from_rgba(0.0, 0.0, 0.0, 0.45)).with_width(1.2),
                );
            }

            // Two draggable white handles (A and B)
            for (idx, hx_raw) in [(0_u8, xa), (1_u8, xb)] {
                let is_drag = *dragging == Some(idx);
                let hw = if is_drag { 16.0 } else { 14.0 };
                let hh = if is_drag { 24.0 } else { 22.0 };
                let hx = hx_raw.clamp(s.x + hw * 0.5, s.x + s.width - hw * 0.5);
                let rx = hx - hw * 0.5;
                let ry = s.y - hh * 0.5;

                // Subtle drop shadow
                frame.fill(
                    &rounded_rect(rx, ry + 1.5, hw, hh, 5.5),
                    Color::from_rgba(0.0, 0.0, 0.0, 0.28),
                );
                // White body + accent border
                frame.fill(&rounded_rect(rx, ry, hw, hh, 5.5), Color::WHITE);
                frame.stroke(
                    &rounded_rect(rx, ry, hw, hh, 5.5),
                    Stroke::default().with_color(self.accent).with_width(2.0),
                );
                // Center vertical grip bar
                frame.fill(
                    &rounded_rect(hx - 1.0, s.y - 5.0, 2.0, 10.0, 1.0),
                    self.accent,
                );
            }
        }

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, x: i32, y: i32, w: i32, h: i32, scale: f64) -> hypr::Monitor {
        hypr::Monitor {
            name: name.into(),
            x,
            y,
            width: w,
            height: h,
            scale,
            ..Default::default()
        }
    }

    #[test]
    fn non_overlapping_corners_preset_computes_exact_overlap() {
        // HDMI-A-1: 3840x2160 @ 1.6 = 2400x1350 at (0, 0)
        // DP-2:     1920x1200 @ 1.06667 = 1800x1125 at (266, 1350)
        let mons = vec![
            mon("HDMI-A-1", 0, 0, 3840, 2160, 1.6),
            mon("DP-2", 266, 1350, 1920, 1200, 1920.0 / 1800.0),
        ];
        let (upper, lower, start, end) = stacked_overlap_pct(&mons).expect("stacked pair");
        assert_eq!(upper, "HDMI-A-1");
        assert_eq!(lower, "DP-2");
        assert!((start - 11.08).abs() < 0.2);
        assert!((end - 86.08).abs() < 0.2);

        let (a, b, inside) = EdgePreset::NonOverlap.bounds(&mons);
        assert_eq!((a, b, inside), (11.0, 86.0, false));
    }
}
