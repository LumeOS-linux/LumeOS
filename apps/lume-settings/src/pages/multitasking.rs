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
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length, Subscription, Task};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{card, fill, group, page, row, stepper, switch, switch_row, text};
use lume_settings_core::multitasking::{self as mt, MultitaskingState};
use lume_shell_core::hypr;

#[derive(Debug, Clone, Default)]
pub struct ReadResult {
    workspace_limit: Option<i64>,
    workspace_swipe: Option<bool>,
    preserve_split: Option<bool>,
    force_split: Option<usize>,
    dim_special: Option<f64>,
    open_classes: Option<Vec<String>>,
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
    force_split_labels: Vec<String>,
    autohide_tiled_labels: Vec<String>,
    topbar_style_labels: Vec<String>,
    tahoe_ink_labels: Vec<String>,
    icons: HashMap<String, widget::icon::Handle>,
    /// Live drag preview for the Dock sliders (persisted on release).
    dock_size: Option<f32>,
    dock_mag: Option<f32>,
    dock_preview: Option<f32>,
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
        let (wl, swipe, preserve, force, dim, clients) = tokio::join!(
            hypr::request("j/getoption misc:workspace_limit"),
            hypr::request("j/getoption gestures:workspace_swipe"),
            hypr::request("j/getoption dwindle:preserve_split"),
            hypr::request("j/getoption dwindle:force_split"),
            hypr::request("j/getoption decoration:dim_special"),
            hypr::request("j/clients"),
        );
        Msg::Read(ReadResult {
            workspace_limit: wl.ok().and_then(|j| mt::parse_workspace_limit(&j)),
            workspace_swipe: swipe.ok().and_then(|j| mt::parse_bool_option(&j)),
            preserve_split: preserve.ok().and_then(|j| mt::parse_bool_option(&j)),
            force_split: force.ok().and_then(|j| mt::parse_force_split(&j)),
            dim_special: dim.ok().and_then(|j| mt::parse_dim_special(&j)),
            open_classes: clients.ok().map(|j| mt::parse_open_classes(&j)),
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
            force_split_labels: mt::FORCE_SPLIT_LABELS.iter().map(|s| (*s).to_string()).collect(),
            autohide_tiled_labels: lume_shell_core::dock::AutohideTiledRule::LABELS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            topbar_style_labels: TOPBAR_STYLE_LABELS.iter().map(|s| (*s).to_string()).collect(),
            tahoe_ink_labels: TAHOE_INK_LABELS.iter().map(|s| (*s).to_string()).collect(),
            icons: HashMap::new(),
            dock_size: None,
            dock_mag: None,
            dock_preview: None,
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
        let island_btn = crate::widgets::small_button("Configurar", Some(Msg::OpenIslandSettings), look);

        let mut topbar_rows: Vec<Element<'a, Msg>> = vec![
            row(
                "Topbar style",
                Some("Choose Tahoe bar-less, frosted glass, separated islands, floating or solid".into()),
                bar_select,
                look,
            ),
            row(
                "Dynamic Island",
                Some("Ligar/desligar, aparência iOS Obsidian, física de mola, orbs e módulos".into()),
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

        page(vec![
            crate::widgets::group_flush("TOPBAR", topbar_card, look),
            group("TOPBAR MODULES", topbar_modules_card, look),
            group("DOCK", dock_card, look),
            group("WORKSPACES", workspaces_card, look),
            group("LAYOUT", layout_card, look),
            group("ALWAYS ON EVERY WORKSPACE", pin_card, look),
            group("SCRATCHPAD", scratchpad_card, look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
