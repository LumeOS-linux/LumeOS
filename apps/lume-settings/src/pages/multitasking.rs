//! Desktop (MultitaskingPage.qml): Topbar style and modules, workspace count
//! and swipe gesture, dwindle split behavior, per-app "always on every
//! workspace" pinning, and scratchpad (special workspace) dim opacity.
//!
//! The five Hyprland options and the open window list are read over Hyprland's
//! socket (`j/getoption`, `j/clients`) once per visit (`new`/`shown`). Option
//! changes apply live via `eval hl.config(...)` and, as in the QML, are not
//! written to Hyprland's config files. Pinning persists `pinned_apps` to
//! `settings.json`, reloads Hyprland so `~/.config/hypr/config/pinned.lua`
//! rebuilds its window rules, and then runs `eval` to pin or unpin windows of
//! that class that are already open.
//!
//! Which way workspaces slide and whether the last leads back to the first
//! belong to lume-comp: they are kept by cosmic-config
//! (`lume_settings_core::workspaces`), which the compositor re-reads live.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length, Subscription, Task};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{card, fill, group, page, row, segmented_control, stepper, switch, switch_row, text};
use lume_settings_core::multitasking::{self as mt, MultitaskingState};
use lume_settings_core::store::Store;
use lume_settings_core::workspaces::{self as ws, WorkspaceConfig, WorkspaceLayout};
use lume_shell_core::hypr;

#[derive(Debug, Clone, Default)]
pub struct ReadResult {
    workspace_limit: Option<i64>,
    workspace_swipe: Option<bool>,
    preserve_split: Option<bool>,
    force_split: Option<usize>,
    dim_special: Option<f64>,
    open_classes: Option<Vec<String>>,
    icon_paths: HashMap<String, Option<PathBuf>>,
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
    topbar_style_labels: Vec<String>,
    tahoe_ink_labels: Vec<String>,
    icons: HashMap<String, widget::icon::Handle>,
    /// Live drag preview for the Topbar geometry sliders (persisted on release).
    topbar_radius: Option<f32>,
    topbar_margin: Option<f32>,
    topbar_scrim_opacity: Option<f32>,
    /// Generation counter for coalescing rapid pin toggles into one reload
    /// (matching `MultitaskingPage.qml`'s 120 ms `applyPinTimer`).
    pin_gen: u64,
    pending_pins: Vec<(String, bool)>,
    /// lume-comp's workspace settings.
    workspaces: Workspaces,
}

/// What the page knows of lume-comp's workspace settings.
#[derive(Debug, Clone, Copy)]
enum Workspaces {
    /// Not under lume-comp: they would do nothing, and are not offered.
    Elsewhere,
    Read(WorkspaceConfig),
    /// Kept, but not readable: said so, and never written over.
    Unreadable,
}

fn read_workspaces() -> Workspaces {
    if !hypr::is_lume_comp() {
        return Workspaces::Elsewhere;
    }
    match ws::read() {
        Ok(w) => Workspaces::Read(w),
        Err(e) => {
            log::warn!("workspaces: {e}");
            Workspaces::Unreadable
        }
    }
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
    WorkspaceLimit(f32),
    WorkspaceSwipe(bool),
    WorkspaceDirection(WorkspaceLayout),
    WorkspaceWrap(bool),
    PreserveSplit(bool),
    ForceSplit(usize),
    DimSpecial(f32),
    SetPinned(String, bool),
    ApplyPins(u64),
    Done,
}

fn resolve_icons_blocking(classes: Vec<String>) -> HashMap<String, Option<PathBuf>> {
    let mut out = HashMap::new();
    for cls in classes {
        let key = cls.to_lowercase();
        if !out.contains_key(&key) {
            let path = crate::icons::resolve_app_icon_path(&key);
            out.insert(key, path);
        }
    }
    out
}

fn read(stored: Option<serde_json::Map<String, serde_json::Value>>, pinned: Vec<String>) -> Task<Msg> {
    Task::future(async move {
        if hypr::is_lume_comp() {
            let mut classes: Vec<String> = lume_shell_core::monitors::lume_wm::lume_comp::snapshot()
                .await
                .map(|wm| {
                    wm.windows
                        .into_iter()
                        .map(|w| w.app_id)
                        .filter(|c| !c.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            classes.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
            classes.dedup();
            let mut to_resolve = pinned;
            to_resolve.extend(classes.iter().cloned());
            let icon_paths = tokio::task::spawn_blocking(move || resolve_icons_blocking(to_resolve))
                .await
                .unwrap_or_default();
            return Msg::Read(ReadResult {
                workspace_limit: stored
                    .as_ref()
                    .and_then(|m| m.get("workspaceLimit"))
                    .and_then(serde_json::Value::as_i64),
                workspace_swipe: stored
                    .as_ref()
                    .and_then(|m| m.get("workspaceSwipe"))
                    .and_then(serde_json::Value::as_bool),
                preserve_split: stored
                    .as_ref()
                    .and_then(|m| m.get("preserveSplit"))
                    .and_then(serde_json::Value::as_bool),
                force_split: stored
                    .as_ref()
                    .and_then(|m| m.get("forceSplit"))
                    .and_then(serde_json::Value::as_u64)
                    .map(|v| v as usize),
                dim_special: stored
                    .as_ref()
                    .and_then(|m| m.get("dimSpecial"))
                    .and_then(serde_json::Value::as_f64),
                open_classes: Some(classes),
                icon_paths,
            });
        }
        let (wl, swipe, preserve, force, dim, clients) = tokio::join!(
            hypr::request("j/getoption misc:workspace_limit"),
            hypr::request("j/getoption gestures:workspace_swipe"),
            hypr::request("j/getoption dwindle:preserve_split"),
            hypr::request("j/getoption dwindle:force_split"),
            hypr::request("j/getoption decoration:dim_special"),
            hypr::request("j/clients"),
        );
        let open_classes = clients.ok().map(|j| mt::parse_open_classes(&j));
        let mut to_resolve = pinned;
        if let Some(ref c) = open_classes {
            to_resolve.extend(c.iter().cloned());
        }
        let icon_paths = tokio::task::spawn_blocking(move || resolve_icons_blocking(to_resolve))
            .await
            .unwrap_or_default();
        Msg::Read(ReadResult {
            workspace_limit: wl.ok().and_then(|j| mt::parse_workspace_limit(&j)),
            workspace_swipe: swipe.ok().and_then(|j| mt::parse_bool_option(&j)),
            preserve_split: preserve.ok().and_then(|j| mt::parse_bool_option(&j)),
            force_split: force.ok().and_then(|j| mt::parse_force_split(&j)),
            dim_special: dim.ok().and_then(|j| mt::parse_dim_special(&j)),
            open_classes,
            icon_paths,
        })
    })
}

async fn hypr_send(request: &str, label: &str) {
    if hypr::is_lume_comp() {
        return;
    }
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
    if hypr::is_lume_comp() {
        return Task::none();
    }
    Task::future(async move {
        hypr_send(&request, label).await;
        Msg::Done
    })
}

/// What the bar is drawn as: the user's pick, else the very tokens the bar
/// takes for it (`topbar::TopbarConfig` of lume-bar).
#[derive(Debug, PartialEq)]
struct BarPick<'a> {
    style: &'a str,
    veil: bool,
    veil_opacity: f32,
}

impl<'a> BarPick<'a> {
    fn of(store: &'a Store) -> BarPick<'a> {
        let t = &lume_ui::tokens::now().bar;
        BarPick {
            style: store.str("topbar_style", if t.transparent > 0.0 { "transparent" } else { "glass" }),
            veil: store.bool("topbar_tahoe_scrim", t.veil > 0.0),
            veil_opacity: store.f64("topbar_tahoe_scrim_opacity", f64::from(t.veil_opacity)).clamp(0.04, 0.75) as f32,
        }
    }
}

/// The veil's subtitle: the new bar keeps one where its words need it.
fn veil_says() -> &'static str {
    if lume_ui::tokens::now().nevoa() {
        "Shade behind the bar. If off, some shade still appears where the wallpaper would make text hard to read."
    } else {
        "Subtle readability fade behind transparent topbar items"
    }
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            state: MultitaskingState::default(),
            force_split_labels: mt::FORCE_SPLIT_LABELS.iter().map(|s| (*s).to_string()).collect(),
            topbar_style_labels: TOPBAR_STYLE_LABELS
                .iter()
                .map(|s| (if *s == "Transparent (Tahoe)" { crate::widgets::said(s, "Transparent") } else { *s }).to_string())
                .collect(),
            tahoe_ink_labels: TAHOE_INK_KEYS
                .iter()
                .enumerate()
                .map(|(i, _)| TAHOE_INK_LABELS[i].to_string())
                .collect(),
            icons: HashMap::new(),
            topbar_radius: None,
            topbar_margin: None,
            topbar_scrim_opacity: None,
            pin_gen: 0,
            pending_pins: Vec::new(),
            workspaces: read_workspaces(),
        };
        let pinned = ctx.store.strings(mt::PINNED_APPS_KEY);
        let stored = ctx.store.object(mt::SETTINGS_KEY).cloned();
        (page, read(stored, pinned))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.workspaces = read_workspaces();
        read(ctx.store.object(mt::SETTINGS_KEY).cloned(), ctx.store.strings(mt::PINNED_APPS_KEY))
    }

    /// Writes the compositor's key (re-read first, the other fields kept);
    /// lume-comp picks it up at once.
    fn write_workspaces(&mut self, change: impl FnOnce(&mut WorkspaceConfig)) {
        if !matches!(self.workspaces, Workspaces::Read(_)) {
            return;
        }
        match ws::write_with(change) {
            Ok(w) => self.workspaces = Workspaces::Read(w),
            Err(e) => {
                log::warn!("workspaces: {e}");
                self.workspaces = read_workspaces();
            }
        }
    }

    fn icon_view<'a>(&self, cls: &str) -> Element<'a, Msg> {
        let key = cls.to_lowercase();
        match self.icons.get(&key) {
            Some(handle) => widget::icon::icon(handle.clone()).size(20).into(),
            None => widget::Space::new().width(20).height(20).into(),
        }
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
                    self.state.open_classes = classes;
                }
                for (key, path) in r.icon_paths {
                    self.icons.entry(key).or_insert_with(|| crate::icons::handle_from_path(path));
                }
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
            Msg::TopbarBool(key, on) => {
                if let Err(e) = ctx.store.set(key, json!(on)) {
                    log::warn!("settings.json {key}: {e}");
                    return Task::none();
                }
                if matches!(
                    key,
                    lume_settings_core::datetime::KEY_SHOW_DATE | lume_settings_core::datetime::KEY_SHOW_SECONDS
                ) {
                    return Task::future(async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            lume_settings_core::datetime::mirror_clock_gsetting(key, on);
                        })
                        .await;
                        Msg::Done
                    });
                }
            }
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
            Msg::WorkspaceDirection(layout) => self.write_workspaces(|w| w.workspace_layout = layout),
            Msg::WorkspaceWrap(on) => self.write_workspaces(|w| w.workspace_wraparound = on),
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
        let bar = BarPick::of(store);
        let cur_bar_style = bar.style;
        let bar_style_idx = TOPBAR_STYLE_KEYS
            .iter()
            .position(|&k| k.eq_ignore_ascii_case(cur_bar_style))
            .unwrap_or(1);
        let cur_tahoe_ink = store.str("topbar_tahoe_ink", "auto");
        let tahoe_ink_idx = TAHOE_INK_KEYS
            .iter()
            .position(|&k| k.eq_ignore_ascii_case(cur_tahoe_ink))
            .unwrap_or(0);
        let tahoe_scrim = bar.veil;
        let tahoe_scrim_opacity = self.topbar_scrim_opacity.unwrap_or(bar.veil_opacity);
        let topbar_border = store.bool("topbar_border", true);
        let topbar_radius = self.topbar_radius.unwrap_or(store.f64("topbar_radius", 11.0).clamp(6.0, 16.0) as f32);
        let topbar_margin = self.topbar_margin.unwrap_or(store.f64("topbar_margin", 6.0).clamp(0.0, 16.0) as f32);

        let bar_select = crate::widgets::select(&self.topbar_style_labels, Some(bar_style_idx), Msg::TopbarStyle, look);
        let island_btn = crate::widgets::small_button("Configure", Some(Msg::OpenIslandSettings), look);

        let mut topbar_rows: Vec<Element<'a, Msg>> = vec![
            row(
                "Topbar style",
                Some(
                    crate::widgets::said(
                        "Choose Tahoe bar-less, frosted glass, separated islands, floating or solid",
                        "Choose bar-less, frosted glass, separated islands, floating or solid",
                    )
                    .into(),
                ),
                bar_select,
                look,
            ),
            row(
                "Dynamic Island",
                Some(
                crate::widgets::said(
                    "Toggle visibility, Obsidian appearance, spring physics, orbs and modules",
                    "Toggle visibility, appearance, spring physics, orbs and modules",
                )
                .into(),
            ),
                island_btn,
                look,
            ),
        ];
        if cur_bar_style.eq_ignore_ascii_case("transparent") {
            let ink_select =
                crate::widgets::select(&self.tahoe_ink_labels, Some(tahoe_ink_idx), Msg::TahoeInk, look);
            topbar_rows.push(row(
                crate::widgets::said("Tahoe text & icon ink", "Text & icon ink"),
                Some("Auto adapts to the top band of your current wallpaper".into()),
                ink_select,
                look,
            ));
            topbar_rows.push(switch_row(
                "Top gradient scrim",
                Some(veil_says().into()),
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

        // ---- WORKSPACES
        let limit_stepper = stepper(
            self.state.workspace_limit as f32,
            mt::WORKSPACE_LIMIT_MIN as f32..=mt::WORKSPACE_LIMIT_MAX as f32,
            1.0,
            Msg::WorkspaceLimit,
            look,
        );
        let mut workspace_rows = vec![
            row("Number of workspaces", None, limit_stepper, look),
            switch_row(
                "Workspace swipe",
                Some("Swipe between workspaces with three fingers".into()),
                self.state.workspace_swipe,
                Msg::WorkspaceSwipe,
                look,
            ),
        ];
        if let Workspaces::Unreadable = self.workspaces {
            workspace_rows.push(row(
                "Switching direction",
                Some(
                    "The compositor's workspace settings could not be read, so they are left as they are \
                     (~/.config/cosmic/com.system76.CosmicComp/v1/workspaces)"
                        .into(),
                ),
                widget::Space::new(),
                look,
            ));
        }
        if let Workspaces::Read(w) = self.workspaces {
            const DIRECTIONS: [(WorkspaceLayout, &str); 2] =
                [(WorkspaceLayout::Horizontal, "Horizontal"), (WorkspaceLayout::Vertical, "Vertical")];
            workspace_rows.push(row(
                "Switching direction",
                Some("Which way workspaces slide when you switch".into()),
                segmented_control(&DIRECTIONS, w.workspace_layout, Msg::WorkspaceDirection, false, look),
                look,
            ));
            workspace_rows.push(switch_row(
                "Wrap around",
                Some("Swiping past the last workspace leads back to the first".into()),
                w.workspace_wraparound,
                Msg::WorkspaceWrap,
                look,
            ));
        }
        let workspaces_card = card(workspace_rows, look);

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
        // The new look's are rows as any other, the words over them the first.
        let new = crate::widgets::nevoa();
        let mut pin_rows: Vec<Element<'a, Msg>> = Vec::with_capacity(n + 1);
        let mut pin_col = widget::column::with_capacity(n * 2 + 1).push(
            widget::container(text::<Msg>(
                "These apps open floating and stay visible on every workspace of their monitor. Super+Y pins or unpins the focused window.",
                11.0,
                look.fg_subtle,
                Weight::Normal,
            ))
            .padding([0, 0, 4, 0]),
        );
        if new {
            pin_rows.push(
                text::<Msg>(
                    "These apps open floating and stay visible on every workspace of their monitor. Super+Y pins or unpins the focused window.",
                    crate::widgets::FONT_SUB,
                    look.fg_subtle,
                    crate::widgets::WEIGHT_BODY,
                )
                .into(),
            );
        }
        for (i, cls) in candidates.into_iter().enumerate() {
            let is_pinned = pinned.iter().any(|p| p == &cls);
            let cls_for_switch = cls.clone();
            let cls_for_row = cls.clone();
            let item = widget::row::with_children(vec![
                self.icon_view(&cls),
                widget::container(text::<Msg>(cls, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW).wrapping(Wrapping::None))
                    .width(Length::Fill)
                    .clip(true)
                    .into(),
                switch(is_pinned, move |want| Msg::SetPinned(cls_for_switch.clone(), want), look),
            ])
            .spacing(12)
            .align_y(Alignment::Center);
            if new {
                pin_rows.push(widget::mouse_area(item).on_press(Msg::SetPinned(cls_for_row, !is_pinned)).into());
                continue;
            }
            let bottom = if i + 1 < n { 8 } else { 0 };
            pin_col = pin_col.push(
                widget::mouse_area(widget::container(item).padding([8, 0, bottom, 0]).width(Length::Fill))
                    .on_press(Msg::SetPinned(cls_for_row, !is_pinned)),
            );
            if i + 1 < n {
                pin_col = pin_col.push(fill(look.row_divider, Length::Fill, 1));
            }
        }
        let pin_card = if new { card(pin_rows, look) } else { crate::widgets::card_pad(pin_col.width(Length::Fill), 14.0, look) };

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

        let mut blocks = vec![
            crate::widgets::group_flush("Topbar", topbar_card, look),
            group("Topbar Modules", topbar_modules_card, look),
            group("Workspaces", workspaces_card, look),
        ];
        if !hypr::is_lume_comp() {
            blocks.push(group("Layout", layout_card, look));
        }
        blocks.push(group("Always on Every Workspace", pin_card, look));
        if !hypr::is_lume_comp() {
            blocks.push(group("Scratchpad", scratchpad_card, look));
        }
        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topbar_bool_keeps_store_and_skips_mirror_when_write_fails() {
        let dir = std::env::temp_dir().join(format!("lume-settings-mt-b2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("broken.json");
        std::fs::write(&bad, "{ broken").unwrap();

        let mut ctx = Ctx {
            store: Store::open(&bad),
            look: crate::look::Look::new(true, cosmic::iced::Color::WHITE),
            goto: None,
            page_scroll: super::super::PageScroll::default(),
        };
        let (mut page, _) = Page::new(&ctx);
        let _ = page.update(Msg::TopbarBool(lume_settings_core::datetime::KEY_SHOW_SECONDS, true), &mut ctx);
        assert!(!ctx.store.bool(lume_settings_core::datetime::KEY_SHOW_SECONDS, false));
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "{ broken");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page over `json`, in a file of its own.
    fn over(name: &str, json: &str) -> (std::path::PathBuf, Ctx) {
        let file = std::env::temp_dir().join(format!("lume-settings-bar-{name}-{}.json", std::process::id()));
        std::fs::write(&file, json).unwrap();
        let look = crate::look::Look::new(true, cosmic::iced::Color::WHITE);
        let ctx = Ctx { store: Store::open(&file), look, goto: None, page_scroll: super::super::PageScroll::default() };
        (file, ctx)
    }

    #[test]
    fn what_was_never_picked_is_what_the_bar_does() {
        let (file, ctx) = over("none", "{}");
        let as_built = if lume_ui::tokens::now().nevoa() {
            BarPick { style: "transparent", veil: true, veil_opacity: 0.25 }
        } else {
            BarPick { style: "glass", veil: false, veil_opacity: 0.22 }
        };
        assert_eq!(BarPick::of(&ctx.store), as_built);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn what_was_picked_stays_whatever_the_look() {
        for (style, veil, opacity) in [("glass", false, 0.5), ("transparent", true, 0.04), ("solid", true, 0.75)] {
            let json = format!(r#"{{"topbar_style":"{style}","topbar_tahoe_scrim":{veil},"topbar_tahoe_scrim_opacity":{opacity}}}"#);
            let (file, ctx) = over("picked", &json);
            assert_eq!(BarPick::of(&ctx.store), BarPick { style, veil, veil_opacity: opacity });
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn opening_the_page_writes_nothing_and_a_pick_does() {
        let (file, mut ctx) = over("open", "{}");
        let (mut page, _) = Page::new(&ctx);
        let _ = page.shown(&ctx);
        drop(page.view(&ctx));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
        assert_eq!(ctx.store.get("topbar_style"), None);
        let _ = page.update(Msg::TopbarStyle(1), &mut ctx);
        assert_eq!(Store::open(&file).str("topbar_style", ""), TOPBAR_STYLE_KEYS[1]);
        std::fs::remove_file(file).unwrap();
    }
}
