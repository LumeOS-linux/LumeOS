//! Dock: visibility, auto-hide & tiled-window rules, click-to-minimize, icon
//! sizing, hover magnification, window preview thumbnails, and a link to
//! multi-monitor placement & shared edge zones in Displays.
//!
//! All settings write live to `settings.json` and are observed by `lume-bar`'s
//! Dock overlay via inotify.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Length, Subscription, Task, mouse};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{
    CARD_PAD_H, RADIUS_GROUP, ROW_MIN_H, ROW_PAD, card, card_flush, group, group_flush, hover_bg,
    page, row, row_hover_color, select, slider, slider_column, slider_pair_row, slider_row,
    switch_row, text,
};
use lume_shell_core::dock::{
    AutohideTiledRule, DockConfig, DockDisplayMode, DockPosition, PREVIEW_SIZE_DEFAULT,
    PREVIEW_SIZE_MAX, PREVIEW_SIZE_MIN,
};
use lume_shell_core::launchpad::{LaunchpadConfig, LaunchpadDensity, LaunchpadSortMode};

pub struct Page {
    autohide_tiled_labels: Vec<String>,
    launchpad_density_labels: Vec<String>,
    launchpad_sort_labels: Vec<String>,
    /// Live drag preview for the Dock sliders (persisted on release).
    dock_size: Option<f32>,
    dock_mag: Option<f32>,
    dock_preview: Option<f32>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Enabled(bool),
    ShowLaunchpad(bool),
    LaunchpadDensity(usize),
    LaunchpadSort(usize),
    LaunchpadBlur(bool),
    Autohide(bool),
    AutohideTiledOnly(bool),
    AutohideTiledRule(usize),
    ClickMinimize(bool),
    IconSize(f32),
    IconSizeDone,
    Magnify(bool),
    MagnifyScale(f32),
    MagnifyScaleDone,
    PreviewSize(f32),
    PreviewSizeDone,
    OpenDisplaysDockZones,
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            autohide_tiled_labels: AutohideTiledRule::LABELS.iter().map(|s| (*s).to_string()).collect(),
            launchpad_density_labels: LaunchpadDensity::LABELS.iter().map(|s| (*s).to_string()).collect(),
            launchpad_sort_labels: LaunchpadSortMode::LABELS.iter().map(|s| (*s).to_string()).collect(),
            dock_size: None,
            dock_mag: None,
            dock_preview: None,
        };
        (page, Task::none())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        Task::none()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Enabled(on) => ctx.set("dock_enabled", json!(on)),
            Msg::ShowLaunchpad(on) => ctx.set("dock_show_launchpad", json!(on)),
            Msg::LaunchpadDensity(idx) => {
                let d = LaunchpadDensity::from_index(idx);
                ctx.set("launchpad_density", json!(d.as_key()));
            }
            Msg::LaunchpadSort(idx) => {
                let s = LaunchpadSortMode::from_index(idx);
                ctx.set("launchpad_default_sort", json!(s.as_key()));
            }
            Msg::LaunchpadBlur(on) => ctx.set("launchpad_blur", json!(on)),
            Msg::Autohide(on) => ctx.set("dock_autohide", json!(on)),
            Msg::AutohideTiledOnly(on) => ctx.set("dock_autohide_tiled_only", json!(on)),
            Msg::AutohideTiledRule(idx) => {
                let rule = AutohideTiledRule::from_index(idx);
                ctx.set("dock_autohide_tiled_rule", json!(rule.as_key()));
            }
            Msg::ClickMinimize(on) => ctx.set("dock_click_minimize", json!(on)),
            Msg::IconSize(v) => self.dock_size = Some(v),
            Msg::IconSizeDone => {
                if let Some(v) = self.dock_size.take() {
                    ctx.set("dock_icon_size", json!(v.round().clamp(36.0, 64.0)));
                }
            }
            Msg::Magnify(on) => ctx.set("dock_magnify", json!(on)),
            Msg::MagnifyScale(v) => self.dock_mag = Some(v),
            Msg::MagnifyScaleDone => {
                if let Some(v) = self.dock_mag.take() {
                    let scale = ((v.round().clamp(10.0, 100.0) / 100.0) * 100.0).round() / 100.0;
                    ctx.set("dock_magnify_scale", json!(scale));
                }
            }
            Msg::PreviewSize(v) => self.dock_preview = Some(v),
            Msg::PreviewSizeDone => {
                if let Some(v) = self.dock_preview.take() {
                    ctx.set("dock_preview_size", json!(v.round().clamp(PREVIEW_SIZE_MIN, PREVIEW_SIZE_MAX)));
                }
            }
            Msg::OpenDisplaysDockZones => {
                super::displays::request_dock_tab();
                ctx.goto = Some(crate::sections::Section::Displays);
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let store = &ctx.store;

        let dock_enabled = store.bool("dock_enabled", true);
        let dock_autohide = store.bool("dock_autohide", true);
        let dock_autohide_tiled_only = store.bool("dock_autohide_tiled_only", false);
        let dock_autohide_tiled_rule =
            AutohideTiledRule::from_key(store.str("dock_autohide_tiled_rule", "at_least_1"));
        let dock_click_min = store.bool("dock_click_minimize", true);
        let dock_magnify = store.bool("dock_magnify", true);
        let dock_size = self.dock_size.unwrap_or(store.f64("dock_icon_size", 48.0).clamp(36.0, 64.0) as f32);
        let dock_mag_pct =
            self.dock_mag.unwrap_or((store.f64("dock_magnify_scale", f64::from(lume_shell_core::dock::MAGNIFY)).clamp(0.1, 1.0) * 100.0).round() as f32);
        let dock_preview = self.dock_preview.unwrap_or(
            store
                .f64("dock_preview_size", f64::from(PREVIEW_SIZE_DEFAULT))
                .clamp(f64::from(PREVIEW_SIZE_MIN), f64::from(PREVIEW_SIZE_MAX)) as f32,
        );

        let mut dock_rows: Vec<Element<'a, Msg>> = vec![switch_row(
            "Show Dock",
            Some("Floating application dock along the screen edge".into()),
            dock_enabled,
            Msg::Enabled,
            look,
        )];

        if dock_enabled {
            dock_rows.push(switch_row(
                "Automatically hide and show the Dock",
                Some("Slide away when not in use; reveal when the pointer hits the edge".into()),
                dock_autohide,
                Msg::Autohide,
                look,
            ));
            if dock_autohide {
                dock_rows.push(switch_row(
                    "Keep visible without tiled windows",
                    Some("Only auto-hide the Dock when tiled windows match the rule below".into()),
                    dock_autohide_tiled_only,
                    Msg::AutohideTiledOnly,
                    look,
                ));
                if dock_autohide_tiled_only {
                    let rule_select: Element<'a, Msg> = select(
                        &self.autohide_tiled_labels,
                        Some(dock_autohide_tiled_rule.index()),
                        Msg::AutohideTiledRule,
                        look,
                    );
                    dock_rows.push(row("Hide Dock when", None, rule_select, look));
                }
            }
            dock_rows.push(switch_row(
                "Click focused app to minimize",
                Some("Clicking the active application in the Dock minimizes its window".into()),
                dock_click_min,
                Msg::ClickMinimize,
                look,
            ));

            let size_col = slider_column(
                "Icon size",
                format!("{} px", dock_size.round() as i32),
                slider(36.0..=64.0, dock_size, 2.0, Msg::IconSize, Some(Msg::IconSizeDone), look),
                "Small",
                "Large",
                look,
            );
            if dock_magnify {
                let mag_col = slider_column(
                    "Magnification",
                    format!("{}%", dock_mag_pct.round() as i32),
                    slider(10.0..=100.0, dock_mag_pct, 5.0, Msg::MagnifyScale, Some(Msg::MagnifyScaleDone), look),
                    "Subtle",
                    "Large",
                    look,
                );
                dock_rows.push(slider_pair_row(size_col, mag_col));
            } else {
                dock_rows.push(slider_row(
                    "Icon size",
                    Some("Base icon size at rest".into()),
                    format!("{} px", dock_size.round() as i32),
                    slider(36.0..=64.0, dock_size, 2.0, Msg::IconSize, Some(Msg::IconSizeDone), look),
                    0.0,
                    look,
                ));
            }

            dock_rows.push(switch_row(
                "Magnification on hover",
                Some("Enlarge icons smoothly as the pointer passes across the Dock".into()),
                dock_magnify,
                Msg::Magnify,
                look,
            ));
            dock_rows.push(slider_row(
                "Window preview size",
                Some("Thumbnail height when hovering running apps in the Dock".into()),
                format!("{} px", dock_preview.round() as i32),
                slider(
                    PREVIEW_SIZE_MIN..=PREVIEW_SIZE_MAX,
                    dock_preview,
                    20.0,
                    Msg::PreviewSize,
                    Some(Msg::PreviewSizeDone),
                    look,
                ),
                0.0,
                look,
            ));
        }
        let dock_card = card(dock_rows, look);

        // Cross-link to Displays -> Dock & Edge Zones (matching mouse.rs / keyboard.rs)
        let cfg = DockConfig::from_store(store);
        let mode_lbl = match cfg.display_mode {
            DockDisplayMode::All => "All Displays",
            DockDisplayMode::Primary => "Primary Display",
            DockDisplayMode::Active => "Active Display",
            DockDisplayMode::Specific => {
                if cfg.specific_display.is_empty() {
                    "Specific Display"
                } else {
                    cfg.specific_display.as_str()
                }
            }
        };
        let pos_lbl = match cfg.primary_position {
            DockPosition::Bottom => "Bottom",
            DockPosition::Left => "Left Sidebar",
            DockPosition::Right => "Right Sidebar",
        };
        let edge_summary = format!(
            "{mode_lbl} · {pos_lbl} · Split edge {}",
            if cfg.split_edge { "On" } else { "Off" }
        );
        let chevron = text::<Msg>("›", 18.0, look.fg_subtle, Weight::Normal);
        let displays_row_inner = widget::row::with_children(vec![
            widget::Space::new().width(0).height(ROW_MIN_H - 2.0 * ROW_PAD).into(),
            widget::container(row(
                "Multi-Monitor & Shared Edge Zones",
                Some(edge_summary.into()),
                chevron,
                look,
            ))
            .width(Length::Fill)
            .into(),
        ])
        .align_y(Alignment::Center);
        let displays_card = card_flush(
            widget::mouse_area(hover_bg(
                widget::container(displays_row_inner).padding([ROW_PAD, CARD_PAD_H]).width(Length::Fill),
                row_hover_color(look),
                RADIUS_GROUP,
            ))
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::OpenDisplaysDockZones),
            look,
        );

        // Launchpad (macOS-style horizontal-scroll app grid) settings card.
        let lp_cfg = LaunchpadConfig::from_store(store);
        let lp_rows: Vec<Element<'a, Msg>> = vec![
            switch_row(
                "Show Launchpad in Dock",
                Some("Pin the horizontal-scroll all-apps grid icon at the start of the Dock".into()),
                store.bool("dock_show_launchpad", true),
                Msg::ShowLaunchpad,
                look,
            ),
            row(
                "Grid density",
                Some("Number of app icons per horizontal Launchpad page".into()),
                select(
                    &self.launchpad_density_labels,
                    Some(lp_cfg.density.index()),
                    Msg::LaunchpadDensity,
                    look,
                ),
                look,
            ),
            row(
                "Default sorting",
                Some("Order used when opening Launchpad (Super + G or Launchpad key)".into()),
                select(
                    &self.launchpad_sort_labels,
                    Some(lp_cfg.default_sort.index()),
                    Msg::LaunchpadSort,
                    look,
                ),
                look,
            ),
            switch_row(
                "Background blur",
                Some("Blur the wallpaper behind the fullscreen Launchpad grid".into()),
                lp_cfg.blur,
                Msg::LaunchpadBlur,
                look,
            ),
        ];
        let lp_card = card(lp_rows, look);

        page(vec![
            group_flush("DOCK", dock_card, look),
            group("LAUNCHPAD", lp_card, look),
            group("DISPLAYS & EDGE ZONES", displays_card, look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
