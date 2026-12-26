//! Displays (DisplaysPage.qml, with the confirm flow of Monitors.qml):
//! arrangement, per-monitor settings, Night Light, and multi-monitor Dock
//! placement & shared edge zones.
//!
//! Edits go to a pending copy of the layout; Apply sends it to Hyprland in
//! one eval. A change that can leave a screen dark (on/off, mirror, mode,
//! scale, rotation) applies at once but reaches monitors.lua only on Keep,
//! and reverts by itself after 15 s; a position-only change is applied and
//! persisted straight away. The countdown runs as tasks, so it goes on with
//! the page off screen, and closing the window mid-countdown reverts before
//! the process ends (`before_exit`).

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::border::Radius;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::gradient::Linear;
use cosmic::iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Gradient, Path, Stroke};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{mouse_area, pin, responsive, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Font, Length, Padding, Pixels, Point, Rectangle,
    Shadow, Size, Subscription, Task, Vector, event, keyboard, mouse,
};
use cosmic::widget::{self, container};
use serde_json::json;

use super::Ctx;
use super::decorations::{Unread, shown};
use crate::demo::Drawn;
use crate::lang::{pt, tr};
use crate::look::Look;
use crate::widgets::{
    self, RADIUS_GROUP, card, card_flush, fill, group, label, plain, row, slider,
    slider_row, switch, switch_row, text,
};
use lume_settings_core::shell_ipc;
use lume_settings_core::store::Store;
use lume_shell_core::bluelight;
use lume_shell_core::display_profiles;
use lume_shell_core::dock::{
    DockConfig, DockDisplayMode, DockPosition, EdgeBarrier, dock_outputs_for_config,
    dock_position_for, dock_trigger_spans, monitor_below, primary_monitor_name,
};
use lume_shell_core::hypr;
use lume_shell_core::monitor_heuristics;
use lume_shell_core::monitor_solver;
use lume_shell_core::monitors::{self, Monitor, Spec};
use lume_ui::text::Style;

const CONFIRM_SECONDS: u32 = 15;
/// The arrangement's table (inside the card's 10 px padding).
const CANVAS_H: f32 = 280.0;
const CANVAS_PAD: f32 = 28.0;
const TOPOLOGY_CANVAS_H: f32 = 280.0;
const FALLBACK_SCALES: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
const TRANSFORMS: [&str; 4] = ["Normal", "90°", "180°", "270°"];
const PRIMARY_KEY: &str = "primary_display";

#[path = "displays_universal.rs"]
pub(crate) mod universal;
#[path = "displays_sidecar.rs"]
pub mod sidecar;
#[path = "displays_art.rs"]
pub(crate) mod art;

static OPEN_DOCK_TAB: AtomicBool = AtomicBool::new(false);
static OPEN_ANDROID_TAB: AtomicBool = AtomicBool::new(false);

/// Ask Displays to open directly on the Dock & Edge Zones tab on the next visit.
pub fn request_dock_tab() {
    OPEN_DOCK_TAB.store(true, Ordering::Relaxed);
}

/// Ask Displays to open on the Android Devices (Universal Control) tab.
pub fn request_android_tab() {
    OPEN_ANDROID_TAB.store(true, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplaysTab {
    Monitors,
    DockAndEdges,
    /// Universal Control: phones and tablets around the screens.
    Android,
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

/// A box being dragged: raw pointer-following target `(lx, ly)`, grab offset
/// in canvas px, and live zero-overlap solved preview coordinates for all tiles.
struct Drag {
    idx: usize,
    /// The main screen's menu bar is in hand (dropped on another screen,
    /// that one becomes the main one), not the screen.
    menu_bar: bool,
    grab: (f32, f32),
    lx: f64,
    ly: f64,
    preview: Vec<(i32, i32)>,
    /// Where it was pressed, and whether the pointer went more than a few
    /// px from there since (the table is then drawn as paths, see `Table`).
    start: Point,
    moved: bool,
}

/// What a key says to the question of the countdown. Held since the button that
/// applied, it says nothing: whoever sees no picture would keep it that way.
fn answer(e: &Event) -> Option<Msg> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat: false, .. }) = e else {
        return None;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key {
        keyboard::Key::Named(keyboard::key::Named::Enter) => Some(Msg::Keep),
        keyboard::Key::Named(keyboard::key::Named::Escape) => Some(Msg::Revert),
        _ => None,
    }
}

/// Logical layout → canvas pixels.
#[derive(Clone, Copy)]
struct Geom {
    min_x: f64,
    min_y: f64,
    fit: f64,
    ox: f64,
    oy: f64,
}

pub struct Page {
    tab: DisplaysTab,
    /// Hyprland's state, as last read.
    current: Vec<Monitor>,
    /// What the page shows and edits.
    pending: Vec<Monitor>,
    /// Live Hyprland monitor list for the Dock topology & edge-zone canvas
    /// (what it draws of them: `drawn_only`).
    hypr_monitors: Vec<hypr::Monitor>,
    /// The topology draws the focused display (the Dock tab, the Dock on
    /// the active display): a focus change is a change to the page.
    follow_focus: bool,
    selected: usize,
    /// The next read replaces `pending` even if Hyprland did not change.
    force_reload: bool,
    canvas_w: Cell<f32>,
    cursor: Point,
    drag: Option<Drag>,
    /// Those that were seen off and came on with the page open: a display may
    /// have gone to sleep meanwhile, and then it is on with nothing on it.
    woken: Vec<String>,

    confirming: bool,
    confirm_left: u32,
    confirm_gen: u64,
    keep_specs: Vec<Spec>,
    revert_specs: Vec<Spec>,

    // Select options of the selected monitor (rebuilt by `sync_options`).
    mirror_names: Vec<String>,
    mirror_labels: Vec<String>,
    resolutions: Vec<String>,
    rate_modes: Vec<String>,
    rate_labels: Vec<String>,
    scales: Vec<f64>,
    scale_labels: Vec<String>,
    transform_labels: Vec<String>,

    // Multi-monitor Dock & shared edge zone controls.
    dock_display_mode_labels: Vec<String>,
    dock_barrier_labels: Vec<String>,
    specific_display_names: Vec<String>,
    specific_display_labels: Vec<String>,
    dock_edge_dwell: Option<f32>,
    /// Live drag preview `(handle_a, handle_b)` on the shared edge bar.
    dock_edge_drag: Option<(f32, f32)>,
    /// Live cursor hover percentage (0..100) along the shared seam.
    dock_edge_hover_pct: Option<f32>,

    night: bool,
    intensity: f32,
    intensity_gen: u64,

    /// The Android Devices tab.
    universal: universal::Devices,
    /// The wallpaper's thumbnail on the screens, and the file it is of.
    wall: Option<art::Wall>,
    wall_path: String,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SelectTab(DisplaysTab),
    Universal(universal::Msg),
    Wall(String, Option<art::Wall>),
    Read(Vec<Monitor>, Option<Vec<hypr::Monitor>>),
    Refresh,
    Reload,
    Press(usize),
    Move(Point),
    Release,
    Enabled(bool),
    Main(bool),
    Mirror(usize),
    Resolution(usize),
    Rate(usize),
    Scale(usize),
    Orientation(usize),
    Apply,
    Discard,
    /// One that is off, from its row in the list of them.
    TurnOn(String),
    Keep,
    Revert,
    Countdown(u64),
    Applied,
    IdentifyDisplays,
    AutoArrange,
    StartArrangeWizard,
    NightLight(bool),
    Intensity(f32),
    WriteIntensity(u64),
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
}

/// The wallpaper's thumbnail (off the UI thread), when it is not the one
/// shown already, in its own proportion (each screen crops it): 960 px
/// cover the largest screen of the table at 1.5×.
fn load_wall(have: &str) -> Task<Msg> {
    let path = lume_settings_core::wallpapers::read_status().current;
    if path.is_empty() || path == have {
        return Task::none();
    }
    Task::future(async move {
        let p = path.clone();
        let thumb = tokio::task::spawn_blocking(move || lume_settings_core::wallpapers::decode_fitted(std::path::Path::new(&p), 960, 960))
            .await
            .ok()
            .flatten();
        let wall = thumb.map(|t| art::Wall::new(t.width, t.height, t.rgba));
        Msg::Wall(path, wall)
    })
}

/// One that is off has the size of its mode: it is told with none, and would
/// be drawn, and pressed, in no room at all.
fn sized(mut monitors: Vec<Monitor>) -> Vec<Monitor> {
    for m in monitors.iter_mut().filter(|m| m.width == 0 || m.height == 0) {
        *m = monitors::with_mode(m, &m.mode);
        if m.width == 0 || m.height == 0 {
            (m.width, m.height) = (1920, 1080);
        }
    }
    monitors
}

/// How far one that is off is drawn from the others, when another is in its place.
const APART: i32 = 96;

/// Where they are drawn, being `at`. The lit ones move while another is off,
/// and may be where that one was: it is drawn beside them all then, so that it is
/// always seen and pressed. Its own place is not touched. On purpose the same
/// of one that mirrors another, which would else be under its source, or over it.
fn apart(pending: &[Monitor], at: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut out = at.to_vec();
    let of = |i: usize, (x, y): (i32, i32)| {
        let (w, h) = monitors::box_size(pending, &pending[i]);
        monitor_solver::MonitorBox::new(x, y, w.max(1), h.max(1))
    };
    let lit = |m: &Monitor| !m.disabled && m.mirror.is_none();
    let mut taken: Vec<_> = (0..pending.len()).filter(|&i| lit(&pending[i])).map(|i| of(i, at[i])).collect();
    for i in (0..pending.len()).filter(|&i| !lit(&pending[i])) {
        let mut one = of(i, at[i]);
        if taken.iter().any(|b| b.overlaps(one)) {
            one.x = taken.iter().map(|b| b.right()).max().unwrap_or(0) + APART;
            out[i] = (one.x, one.y);
        }
        taken.push(one);
    }
    out
}

fn read() -> Task<Msg> {
    Task::future(async {
        if hypr::is_lume_comp() {
            match monitors::lume_wm::lume_comp::snapshot().await {
                Ok(wm) => {
                    let mons = monitors::monitors_at_home(&wm);
                    let hypr_monitors = hypr::state_from_wm(&wm).monitors;
                    return Msg::Read(mons, Some(hypr_monitors));
                }
                Err(err) => {
                    log::warn!("displays: lume-comp snapshot failed: {err}");
                    return Msg::Read(Vec::new(), None);
                }
            }
        }
        let (mons, hypr_mons) = tokio::join!(monitors::read(), hypr::request("j/monitors"));
        let hypr_monitors = hypr_mons
            .ok()
            .and_then(|j| serde_json::from_str::<Vec<hypr::Monitor>>(&j).ok());
        Msg::Read(mons, hypr_monitors)
    })
}

/// The monitors as the page draws them: the workspace each shows, and the
/// one with the focus, are not drawn (the focus is, only on the Dock tab with
/// the Dock on the active display: `follow_focus`), so they are left out and
/// a change in them is no change to the page.
fn drawn_only(monitors: &mut [hypr::Monitor], follow_focus: bool) {
    for m in monitors {
        m.active_workspace = Default::default();
        m.special_workspace = Default::default();
        if !follow_focus {
            m.focused = false;
        }
    }
}

/// The monitors as lume-comp publishes them. Its state changes with every
/// focus, workspace and window change too; only a change in what the page
/// draws (`drawn_only`: modes, places, scales, mirrors) reaches it, so a
/// page at rest, shown or not, is not woken. The stream lives as long as
/// the subscription: leaving the page ends it, and its connection.
fn lume_comp_monitors(follow_focus: &bool) -> impl cosmic::iced::futures::Stream<Item = Msg> + use<> {
    let follow_focus = *follow_focus;
    cosmic::iced::stream::channel(1, async move |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut rx = monitors::lume_wm::lume_comp::subscribe();
        let mut last: Option<(Vec<Monitor>, Vec<hypr::Monitor>)> = None;
        while rx.changed().await.is_ok() {
            let now = {
                let wm = rx.borrow_and_update();
                let mut hm = hypr::state_from_wm(&wm).monitors;
                drawn_only(&mut hm, follow_focus);
                (monitors::monitors_at_home(&wm), hm)
            };
            if last.as_ref() == Some(&now) {
                continue;
            }
            last = Some(now.clone());
            if out.send(Msg::Read(now.0, Some(now.1))).await.is_err() {
                return;
            }
        }
    })
}

fn later(ms: u64, msg: Msg) -> Task<Msg> {
    Task::future(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        msg
    })
}

fn send_shell_ipc(line: &str) {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let sock = dir.join("lume-bar.sock");
    let msg = format!("{}\n", line.trim_end_matches('\n'));
    if let Err(e) = std::os::unix::net::UnixStream::connect(&sock)
        .and_then(|mut s| std::io::Write::write_all(&mut s, msg.as_bytes()))
    {
        log::warn!("displays: shell_ipc `{line}` failed: {e}");
    }
}

/// Applies (and persists, if asked) off the UI thread. The lid override,
/// when there is one, was written before this is called, so the shell's
/// lid policy never sees the change without it.
fn run_apply(specs: Vec<Spec>, persist: bool) -> Task<Msg> {
    Task::future(async move {
        match monitors::apply(specs, persist).await {
            Ok(()) if persist => {
                let live = monitors::read().await;
                if !live.is_empty() {
                    let fps = display_profiles::fingerprints_for_monitors(&live);
                    let primary = monitor_heuristics::pick_primary_name(&live).map(str::to_string);
                    let mut store = display_profiles::DisplayProfileStore::load();
                    store.save_profile(&live, &fps, false, primary);
                    if let Err(e) = store.save() {
                        log::warn!("displays: save profile: {e}");
                    }
                }
            }
            Ok(()) => {}
            Err(e) => log::warn!("displays: {e}"),
        }
        Msg::Applied
    })
}

fn bluelight_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/lumeos/bluelight.json")
}

/// Valid fractional scales on Hyprland's 1/120 grid (`1.0×`..=`3.0×`),
/// delegating to [`monitor_solver::valid_scales`] so standard fractional scales
/// (such as `1.5×` on `2560×1440` and `1.25×`/`1.5×` on `1366×768`) are always
/// available alongside exact 1/120 integer divisors.
fn valid_scales(width: u32, height: u32) -> Vec<f64> {
    if width == 0 || height == 0 {
        return FALLBACK_SCALES.to_vec();
    }
    monitor_solver::valid_scales(width, height)
}

/// "1×", "1.25×", "1.33×", "1.875×" (keeps exact 1/8th fractions like 1.875).
fn scale_label(s: f64) -> String {
    let thousandths = (s * 1000.0).round() as i64;
    if thousandths % 10 != 0 && (s * 8.0 - (s * 8.0).round()).abs() < 1e-4 {
        format!("{}×", thousandths as f64 / 1000.0)
    } else {
        format!("{}×", (s * 100.0).round() / 100.0)
    }
}

fn scale_label_for(s: f64, width: u32, height: u32) -> String {
    if width == 0 || height == 0 {
        return scale_label(s);
    }
    let lw = (f64::from(width) / s).round() as u32;
    let lh = (f64::from(height) / s).round() as u32;
    format!("{} ({lw}×{lh})", scale_label(s))
}

fn nearest_scale(scales: &[f64], v: f64) -> usize {
    let mut best = 0;
    for (i, s) in scales.iter().enumerate() {
        if (s - v).abs() < (scales[best] - v).abs() {
            best = i;
        }
    }
    best
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let initial_tab = if OPEN_DOCK_TAB.swap(false, Ordering::Relaxed) {
            DisplaysTab::DockAndEdges
        } else if OPEN_ANDROID_TAB.swap(false, Ordering::Relaxed) {
            DisplaysTab::Android
        } else {
            DisplaysTab::Monitors
        };
        let mut p = Page {
            tab: initial_tab,
            current: Vec::new(),
            pending: Vec::new(),
            hypr_monitors: Vec::new(),
            follow_focus: false,
            selected: 0,
            force_reload: true,
            canvas_w: Cell::new(600.0),
            cursor: Point::ORIGIN,
            drag: None,
            woken: Vec::new(),
            confirming: false,
            confirm_left: 0,
            confirm_gen: 0,
            keep_specs: Vec::new(),
            revert_specs: Vec::new(),
            mirror_names: Vec::new(),
            mirror_labels: Vec::new(),
            resolutions: Vec::new(),
            rate_modes: Vec::new(),
            rate_labels: Vec::new(),
            scales: FALLBACK_SCALES.to_vec(),
            scale_labels: FALLBACK_SCALES.iter().map(|s| scale_label(*s)).collect(),
            transform_labels: TRANSFORMS.iter().map(|s| s.to_string()).collect(),
            dock_display_mode_labels: DockDisplayMode::LABELS.iter().map(|s| (*s).to_string()).collect(),
            dock_barrier_labels: EdgeBarrier::LABELS.iter().map(|s| (*s).to_string()).collect(),
            specific_display_names: Vec::new(),
            specific_display_labels: Vec::new(),
            dock_edge_dwell: None,
            dock_edge_drag: None,
            dock_edge_hover_pct: None,
            night: false,
            intensity: 0.6,
            intensity_gen: 0,
            universal: universal::Devices::new(),
            wall: None,
            wall_path: String::new(),
        };
        p.read_bluelight();
        let scan = if p.tab == DisplaysTab::Android { p.universal.scan().map(Msg::Universal) } else { Task::none() };
        (p, Task::batch([read(), scan, load_wall("")]))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        if OPEN_DOCK_TAB.swap(false, Ordering::Relaxed) {
            self.tab = DisplaysTab::DockAndEdges;
        }
        if OPEN_ANDROID_TAB.swap(false, Ordering::Relaxed) {
            self.tab = DisplaysTab::Android;
        }
        self.follow_focus = self.draws_focus(ctx);
        self.read_bluelight();
        if self.confirming {
            return read();
        }
        self.confirm_left = 0;
        self.force_reload = true;
        let wall = load_wall(&self.wall_path);
        if self.tab == DisplaysTab::Android {
            return Task::batch([read(), self.universal.scan().map(Msg::Universal), wall]);
        }
        Task::batch([read(), wall])
    }

    /// Cleanly resets any transient modal/countdown state when leaving the page.
    pub fn left(&mut self) {
        if self.confirming {
            self.before_exit();
            self.confirming = false;
            self.confirm_left = 0;
            self.confirm_gen += 1;
            self.keep_specs.clear();
            self.revert_specs.clear();
        } else {
            self.confirm_left = 0;
        }
        self.drag = None;
        self.woken.clear();
    }

    fn sync_monitor_labels(&mut self) {
        let primary = primary_monitor_name(&self.hypr_monitors).map(str::to_string);
        self.specific_display_names.clear();
        self.specific_display_labels.clear();
        for m in &self.hypr_monitors {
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

    /// Mid-countdown when the window goes away: nobody can press Keep any
    /// more, so revert now (the shell's Monitors did it after 15 s).
    pub fn before_exit(&self) {
        if !self.confirming {
            return;
        }
        let back = self.revert_specs.clone();
        let done = std::thread::spawn(move || match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => {
                if let Err(e) = rt.block_on(monitors::apply(back, false)) {
                    log::warn!("displays: revert on exit: {e}");
                }
            }
            Err(e) => log::warn!("displays: revert on exit: {e}"),
        });
        let _ = done.join();
    }

    fn read_bluelight(&mut self) {
        let s = Store::open(bluelight_path());
        self.night = s.bool("enabled", false);
        self.intensity = s.get("intensity").and_then(|v| v.as_f64()).map(|v| v.clamp(0.0, 1.0) as f32).unwrap_or(0.6);
    }

    fn temp(&self) -> u32 {
        bluelight::State { intensity: self.intensity, ..Default::default() }.temp()
    }

    fn sel(&self) -> Option<&Monitor> {
        self.pending.get(self.selected)
    }

    fn dirty(&self) -> bool {
        self.pending != self.current
    }

    #[cfg(test)]
    pub(crate) fn universal(&self) -> &universal::Devices {
        &self.universal
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.pending.iter().position(|m| m.name == name)
    }

    /// The lit outputs mirroring `name`.
    fn mirrors_of(&self, name: &str) -> Vec<&Monitor> {
        self.pending.iter().filter(|m| !m.disabled && m.mirror.as_deref() == Some(name)).collect()
    }

    fn sel_is_last_active(&self) -> bool {
        self.sel().is_some_and(|m| !m.disabled) && self.pending.iter().filter(|m| !m.disabled).count() <= 1
    }

    /// The output carrying the bar: the user's explicit primary choice while it
    /// is lit standalone, else the smart primary heuristic (external > internal
    /// when docked, higher area & refresh rate), else the first lit output.
    fn main_name(&self, ctx: &Ctx) -> String {
        let lit: Vec<&str> =
            self.current.iter().filter(|m| !m.disabled && m.mirror.is_none()).map(|m| m.name.as_str()).collect();
        let want = ctx.store.str(PRIMARY_KEY, "");
        if !want.is_empty() && lit.contains(&want) {
            return want.to_string();
        }
        monitor_heuristics::pick_primary_name(&self.current)
            .filter(|n| lit.contains(n))
            .map(str::to_string)
            .or_else(|| lit.first().map(|n| n.to_string()))
            .unwrap_or_default()
    }

    fn reload(&mut self) {
        let sel_name = self.sel().map(|m| m.name.clone());
        self.pending = self.current.clone();
        if let Some(name) = sel_name {
            self.selected = self.index_of(&name).unwrap_or(self.selected.min(self.pending.len().saturating_sub(1)));
        }
        if self.selected >= self.pending.len() {
            self.selected = 0;
        }
        self.sync_options();
    }

    fn cur_res(&self) -> String {
        self.sel().map(|m| format!("{}x{}", m.width, m.height)).unwrap_or_default()
    }

    fn sync_options(&mut self) {
        self.mirror_names.clear();
        self.mirror_labels = vec![tr("Não (estender)", "Off (extend)").to_string()];
        self.resolutions.clear();
        self.rate_modes.clear();
        self.rate_labels.clear();
        let Some(sel) = self.sel().cloned() else { return };
        for (i, m) in self.pending.iter().enumerate() {
            if i == self.selected || m.disabled {
                continue;
            }
            if m.mirror.as_deref().is_some_and(|src| src != sel.name) {
                continue;
            }
            self.mirror_names.push(m.name.clone());
            self.mirror_labels.push(format!("{} ({})", art::screen_name(&m.name, &m.make, &m.model, pt()), m.name));
        }
        self.resolutions = monitors::resolutions(&sel.modes);
        self.rate_modes = monitors::modes_at(&sel.modes, &self.cur_res());
        self.rate_labels = self.rate_modes.iter().map(|m| monitors::rate_label(m)).collect();
        // Filter valid Hyprland scales for this monitor's physical resolution (or its mirror source's).
        let (sw, sh) = match &sel.mirror {
            Some(src) => self.index_of(src).map(|t| (self.pending[t].width, self.pending[t].height)).unwrap_or((sel.width, sel.height)),
            None => (sel.width, sel.height),
        };
        self.scales = valid_scales(sw, sh);
        self.scale_labels = self.scales.iter().map(|&s| scale_label_for(s, sw, sh)).collect();
    }

    /// Where each is drawn at rest.
    fn places(&self) -> Vec<(i32, i32)> {
        let at: Vec<_> = self.pending.iter().map(|m| (m.x, m.y)).collect();
        apart(&self.pending, &at)
    }

    /// Canvas geometry for a canvas `width` px wide.
    fn geom(&self, width: f32) -> Geom {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (m, (x, y)) in self.pending.iter().zip(self.places()) {
            let (w, h) = monitors::box_size(&self.pending, m);
            min_x = min_x.min(x as f64);
            min_y = min_y.min(y as f64);
            max_x = max_x.max((x + w) as f64);
            max_y = max_y.max((y + h) as f64);
        }
        let (bw, bh) = if min_x > max_x { (min_x, min_y) = (0.0, 0.0); (1.0, 1.0) } else { (max_x - min_x, max_y - min_y) };
        let (w, h) = (width as f64, CANVAS_H as f64);
        let pad = CANVAS_PAD as f64;
        let fit = ((w - pad * 2.0) / bw.max(1.0)).min((h - pad * 2.0) / bh.max(1.0)).max(0.0001);
        Geom { min_x, min_y, fit, ox: (w - bw * fit) / 2.0, oy: (h - bh * fit) / 2.0 }
    }

    fn patch(&mut self, f: impl FnOnce(&mut Monitor)) {
        if let Some(m) = self.pending.get_mut(self.selected) {
            f(m);
        }
        self.pending = monitors::pack_layout(&self.pending, Some(self.selected));
        self.sync_options();
    }

    fn revert(&mut self) -> Task<Msg> {
        if !self.confirming {
            self.confirm_left = 0;
            return Task::none();
        }
        self.confirming = false;
        self.confirm_left = 0;
        self.confirm_gen += 1;
        self.keep_specs.clear();
        run_apply(std::mem::take(&mut self.revert_specs), false)
    }

    fn tick(&self) -> Task<Msg> {
        later(1000, Msg::Countdown(self.confirm_gen))
    }

    fn draws_focus(&self, ctx: &Ctx) -> bool {
        self.tab == DisplaysTab::DockAndEdges && DockConfig::from_store(&ctx.store).display_mode == DockDisplayMode::Active
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        let task = self.update_page(msg, ctx);
        self.follow_focus = self.draws_focus(ctx);
        task
    }

    fn update_page(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::SelectTab(tab) => {
                self.tab = tab;
                if tab == DisplaysTab::Monitors {
                    self.dock_edge_hover_pct = None;
                }
                if tab == DisplaysTab::Android {
                    return self.universal.scan().map(Msg::Universal);
                }
            }
            Msg::Universal(m) => return self.universal.update(m, &self.hypr_monitors).map(Msg::Universal),
            Msg::Read(list, hypr_monitors) => {
                let list = sized(list);
                for m in &list {
                    if m.disabled {
                        self.woken.retain(|name| *name != m.name);
                    } else if self.current.iter().any(|was| was.disabled && was.name == m.name) {
                        self.woken.push(m.name.clone());
                    }
                }
                let changed = list != self.current;
                self.current = list;
                if self.drag.is_none() && (changed || self.force_reload) {
                    self.force_reload = false;
                    self.reload();
                }
                if let Some(mut hm) = hypr_monitors {
                    drawn_only(&mut hm, self.draws_focus(ctx));
                    self.hypr_monitors = hm;
                    self.sync_monitor_labels();
                }
            }
            Msg::Wall(path, wall) => {
                if wall.is_some() {
                    self.wall_path = path;
                    self.wall = wall;
                }
            }
            Msg::Refresh => return read(),
            Msg::Reload => {
                self.force_reload = true;
                return read();
            }
            Msg::Press(i) => {
                if let Some(m) = self.pending.get(i) {
                    let g = self.geom(self.canvas_w.get());
                    let (mx, my) = self.places()[i];
                    let bx = (g.ox + (mx as f64 - g.min_x) * g.fit) as f32;
                    let by = (g.oy + (my as f64 - g.min_y) * g.fit) as f32;
                    let preview = self.pending.iter().map(|mon| (mon.x, mon.y)).collect();
                    let (_, bh) = monitors::box_size(&self.pending, m);
                    let r = Rectangle::new(Point::new(bx, by), Size::new(1.0, (bh as f64 * g.fit) as f32));
                    let menu_bar = m.name == self.main_name(ctx)
                        && !m.disabled
                        && m.mirror.is_none()
                        && self.cursor.y <= by + 2.6 + art::menu_bar_h(r) + 3.0;
                    self.drag = Some(Drag {
                        idx: i,
                        menu_bar,
                        grab: (self.cursor.x - bx, self.cursor.y - by),
                        lx: mx as f64,
                        ly: my as f64,
                        preview,
                        start: self.cursor,
                        moved: false,
                    });
                    self.selected = i;
                    self.sync_options();
                }
            }
            Msg::Move(p) => {
                self.cursor = p;
                if let Some(d) = self.drag.as_mut() {
                    d.moved |= (p.x - d.start.x).hypot(p.y - d.start.y) > 3.0;
                }
                if self.drag.as_ref().is_some_and(|d| !d.menu_bar) {
                    let g = self.geom(self.canvas_w.get());
                    let (idx, lx, ly) = {
                        let d = self.drag.as_mut().unwrap();
                        d.lx = (p.x - d.grab.0) as f64 / g.fit - g.ox / g.fit + g.min_x;
                        d.ly = (p.y - d.grab.1) as f64 / g.fit - g.oy / g.fit + g.min_y;
                        (d.idx, d.lx, d.ly)
                    };
                    let solved = monitors::solve_drag_pending(&self.pending, idx, lx.round() as i32, ly.round() as i32);
                    if let Some(d) = self.drag.as_mut() {
                        d.preview = solved;
                    }
                }
            }
            Msg::Release => {
                if let Some(d) = self.drag.take_if(|d| d.menu_bar) {
                    // Dropped on a lit screen: the top bar goes there.
                    let g = self.geom(self.canvas_w.get());
                    let to = self.pending.iter().find(|m| {
                        let (bw, bh) = monitors::box_size(&self.pending, m);
                        let x = (g.ox + (m.x as f64 - g.min_x) * g.fit) as f32;
                        let y = (g.oy + (m.y as f64 - g.min_y) * g.fit) as f32;
                        !m.disabled
                            && m.mirror.is_none()
                            && Rectangle::new(Point::new(x, y), Size::new((bw as f64 * g.fit) as f32, (bh as f64 * g.fit) as f32)).contains(self.cursor)
                    });
                    if let Some(to) = to.map(|m| m.name.clone())
                        && to != self.pending[d.idx].name
                    {
                        ctx.set(PRIMARY_KEY, serde_json::Value::String(to.clone()));
                        self.selected = self.index_of(&to).unwrap_or(self.selected);
                        self.sync_options();
                    }
                } else if let Some(d) = self.drag.take().filter(|d| d.moved) {
                    // Only pressed, it is chosen and stays where it is.
                    let solved = monitors::solve_drag_pending(
                        &self.pending,
                        d.idx,
                        d.lx.round() as i32,
                        d.ly.round() as i32,
                    );
                    for (m, (x, y)) in self.pending.iter_mut().zip(solved) {
                        m.x = x;
                        m.y = y;
                    }
                    self.pending = monitors::normalized(&self.pending);
                }
            }
            Msg::Enabled(on) => {
                if !on && self.sel_is_last_active() {
                    return Task::none();
                }
                if let Some(name) = self.sel().map(|m| m.name.clone()) {
                    if on {
                        monitors::unshift(&mut self.pending);
                    }
                    monitors::set_enabled(&mut self.pending, &name, on);
                    self.pending = monitors::pack_layout(&self.pending, Some(self.selected));
                    self.sync_options();
                }
            }
            Msg::TurnOn(name) => {
                if let Some(i) = self.index_of(&name) {
                    self.selected = i;
                    return self.update_page(Msg::Enabled(true), ctx);
                }
            }
            Msg::Main(on) => {
                if let Some(name) = self.sel().map(|m| m.name.clone()) {
                    ctx.set(PRIMARY_KEY, serde_json::Value::String(if on { name } else { String::new() }));
                }
            }
            Msg::Mirror(i) => {
                if let Some(name) = self.sel().map(|m| m.name.clone()) {
                    let src = i.checked_sub(1).and_then(|j| self.mirror_names.get(j).cloned());
                    if src.is_none() {
                        monitors::unshift(&mut self.pending);
                    }
                    monitors::set_mirror_source(&mut self.pending, &name, src.as_deref());
                    self.pending = monitors::pack_layout(&self.pending, Some(self.selected));
                    self.sync_options();
                }
            }
            Msg::Resolution(i) => {
                let Some(res) = self.resolutions.get(i).cloned() else { return Task::none() };
                let modes = self.sel().map(|m| monitors::modes_at(&m.modes, &res)).unwrap_or_default();
                if let Some(mode) = modes.first().cloned() {
                    self.patch(|m| {
                        *m = monitors::with_mode(m, &mode);
                        let allowed = valid_scales(m.width, m.height);
                        let nearest = allowed[nearest_scale(&allowed, m.scale)];
                        if (nearest - m.scale).abs() > 1e-4 {
                            m.scale = nearest;
                        }
                    });
                }
            }
            Msg::Rate(i) => {
                if let Some(mode) = self.rate_modes.get(i).cloned() {
                    self.patch(|m| *m = monitors::with_mode(m, &mode));
                }
            }
            Msg::Scale(i) => {
                // A mirror shares its source's scale: the select sets the source's.
                let target = match self.sel().and_then(|m| m.mirror.clone()) {
                    Some(src) => self.index_of(&src),
                    None => Some(self.selected),
                };
                if let (Some(t), Some(s)) = (target, self.scales.get(i).copied()) {
                    self.pending[t].scale = s;
                    self.pending = monitors::pack_layout(&self.pending, Some(t));
                    self.sync_options();
                }
            }
            Msg::Orientation(i) => self.patch(|m| m.transform = i.min(3) as u8),
            Msg::Apply => {
                if !self.dirty() {
                    return Task::none();
                }
                self.pending = monitors::pack_layout(&self.pending, Some(self.selected));
                let specs: Vec<Spec> = self.pending.iter().map(Monitor::to_spec).collect();
                // A second Apply mid-countdown keeps the FIRST "before".
                let before = if self.confirming {
                    std::mem::take(&mut self.revert_specs)
                } else {
                    self.current.iter().map(Monitor::to_spec).collect()
                };
                let ask = self.confirming || monitors::needs_confirm(&self.current, &specs);
                shell_ipc::lid_override();
                if !ask {
                    return run_apply(specs, true);
                }
                self.keep_specs = specs.clone();
                self.revert_specs = before;
                self.confirm_left = CONFIRM_SECONDS;
                self.confirming = true;
                self.confirm_gen += 1;
                return Task::batch([run_apply(specs, false), self.tick()]);
            }
            Msg::Discard => self.reload(),
            Msg::Keep => {
                if !self.confirming {
                    self.confirm_left = 0;
                    return Task::none();
                }
                self.confirming = false;
                self.confirm_left = 0;
                self.confirm_gen += 1;
                self.revert_specs.clear();
                return run_apply(std::mem::take(&mut self.keep_specs), true);
            }
            Msg::Revert => return self.revert(),
            Msg::Countdown(generation) => {
                if generation != self.confirm_gen || !self.confirming {
                    return Task::none();
                }
                self.confirm_left = self.confirm_left.saturating_sub(1);
                if self.confirm_left == 0 {
                    return self.revert();
                }
                return self.tick();
            }
            Msg::Applied => {
                return later(600, Msg::Reload);
            }
            Msg::IdentifyDisplays => {
                return Task::future(async { send_shell_ipc("identify show 4") }).discard();
            }
            Msg::AutoArrange => {
                self.pending = monitor_heuristics::auto_arrange(&self.pending);
                self.sync_options();
            }
            Msg::StartArrangeWizard => {
                return Task::future(async { send_shell_ipc("arrange start") }).discard();
            }
            Msg::NightLight(on) => {
                self.night = on;
                return Task::future(bluelight::set_enabled(on)).discard();
            }
            Msg::Intensity(v) => {
                self.intensity = v.clamp(0.0, 1.0);
                self.intensity_gen += 1;
                return later(150, Msg::WriteIntensity(self.intensity_gen));
            }
            Msg::WriteIntensity(generation) => {
                if generation == self.intensity_gen {
                    return Task::future(bluelight::set_intensity(self.intensity)).discard();
                }
            }
            Msg::DockDisplayMode(idx) => {
                let mode = DockDisplayMode::from_index(idx);
                ctx.set("dock_display_mode", json!(mode.as_key()));
                if mode == DockDisplayMode::Specific && ctx.store.str("dock_specific_display", "").is_empty() {
                    if let Some(first) = primary_monitor_name(&self.hypr_monitors)
                        .or_else(|| self.hypr_monitors.first().map(|m| m.name.as_str()))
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
                let (a, b, inside) = preset.bounds(&self.hypr_monitors);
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
        }
        Task::none()
    }

    // ---- view ---------------------------------------------------------------

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut blocks: Vec<Element<'a, Msg>> = vec![self.tab_switcher(look)];
        match self.tab {
            DisplaysTab::Monitors => {
                blocks.push(self.arrangement(ctx));
                if self.dirty() {
                    blocks.push(self.apply_bar(look));
                }
                if self.pending.iter().any(|m| m.disabled) {
                    blocks.push(self.off_card(look));
                }
                if let Some(sel) = self.sel() {
                    blocks.push(self.monitor_card(sel, ctx));
                }
                if shown(Unread::NightLight) {
                    blocks.push(self.night_light(look));
                }
            }
            DisplaysTab::DockAndEdges => {
                let mut dock_cfg = DockConfig::from_store(&ctx.store);
                if let Some((a, b)) = self.dock_edge_drag {
                    dock_cfg.edge_handle_a = a;
                    dock_cfg.edge_handle_b = b;
                }
                if let Some(dwell) = self.dock_edge_dwell {
                    dock_cfg.edge_dwell_ms = dwell.round().clamp(30.0, 260.0) as u32;
                }
                blocks.push(group(
                    "Interactive Multi-Monitor Dock & Edge Zones",
                    self.dock_topology_card(&dock_cfg, look),
                    look,
                ));
                blocks.push(group(
                    "Dock Placement & Displays",
                    self.dock_placement_card(&dock_cfg, look),
                    look,
                ));
                blocks.push(group(
                    "Shared Bottom Edge Behavior",
                    self.dock_edge_card(&dock_cfg, look),
                    look,
                ));
                blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
            }
            DisplaysTab::Android => {
                blocks.extend(self.universal.view(&self.hypr_monitors, look, self.wall.as_ref(), &self.main_name(ctx), Msg::Universal));
                blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
            }
        }
        widgets::page_spaced(blocks, 16.0)
    }

    fn tab_switcher<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        widgets::segmented_control(
            &[
                (DisplaysTab::Monitors, tr("Monitores e arranjo", "Monitors & Arrangement")),
                (DisplaysTab::DockAndEdges, tr("Dock e zonas de borda", "Dock & Edge Zones")),
                (DisplaysTab::Android, tr("Aparelhos Android", "Android Devices")),
            ],
            self.tab,
            Msg::SelectTab,
            true,
            look,
        )
    }

    /// The arrangement card: the table with the screens (drawn by `art`),
    /// then the selected screen's name and the arrangement buttons.
    fn arrangement<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let main = self.main_name(ctx);
        let table = responsive(move |size| self.boxes(size.width, &main, look));
        let area = mouse_area(table).on_move(Msg::Move);
        // The table is CANVAS_H tall inside the padding.
        let scene = widget::container(area).width(Length::Fill).height(CANVAS_H + 20.0).padding(10);
        let mut col = vec![scene.into()];
        if let Some(sel) = self.sel() {
            col.push(self.monitor_header(sel, ctx));
        }
        plain(widget::column::with_children(col), look.card_bg, Border { radius: RADIUS_GROUP.into(), width: 1.0, color: look.card_edge })
            .width(Length::Fill)
            .clip(true)
            .into()
    }

    /// A screen's name as the table shows it (from its EDID).
    fn screen_label(&self, name: &str) -> String {
        match self.pending.iter().chain(&self.current).find(|m| m.name == name) {
            Some(m) => art::screen_name(&m.name, &m.make, &m.model, pt()),
            None => name.to_string(),
        }
    }

    fn boxes<'a>(&'a self, width: f32, main: &str, look: &'a Look) -> Element<'a, Msg> {
        self.canvas_w.set(width);
        if self.pending.is_empty() {
            return widget::container(label(tr("Nenhuma tela encontrada", "No monitors detected"), 13.0, look.fg_subtle)).center(Length::Fill).into();
        }
        let g = self.geom(width);
        let number_map = monitor_heuristics::display_number_map(&self.current);
        let mut next_fallback_num = number_map.len() + 1;
        let mut screens = Vec::with_capacity(self.pending.len());
        let mut layers = stack![];
        let places = match &self.drag {
            Some(d) if !d.menu_bar && d.moved && d.preview.len() == self.pending.len() => apart(&self.pending, &d.preview),
            _ => self.places(),
        };
        for (i, m) in self.pending.iter().enumerate() {
            let (lx, ly) = (places[i].0 as f64, places[i].1 as f64);
            let (bw, bh) = monitors::box_size(&self.pending, m);
            let (w, h) = ((bw as f64 * g.fit) as f32, (bh as f64 * g.fit) as f32);
            let x = (g.ox + (lx - g.min_x) * g.fit) as f32;
            let y = (g.oy + (ly - g.min_y) * g.fit) as f32;
            let num = number_map.iter().find(|(n, _)| n == &m.name).map(|&(_, idx)| idx).unwrap_or_else(|| {
                let v = next_fallback_num;
                next_fallback_num += 1;
                v
            });
            let (state, sub) = if m.disabled {
                (art::ScreenState::Off, tr("Desligada", "Off").to_string())
            } else if let Some(src) = &m.mirror {
                (art::ScreenState::Mirror, format!("{} {}", tr("Espelha", "Mirrors"), self.screen_label(src)))
            } else {
                let scale = format!("{}", (m.scale * 1000.0).round() / 1000.0);
                let scale = if pt() { scale.replace('.', ",") } else { scale };
                (art::ScreenState::On, format!("{} × {} · {scale}×", m.width, m.height))
            };
            screens.push(TableScreen {
                rect: Rectangle::new(Point::new(x, y), Size::new(w, h)),
                label: self.screen_label(&m.name),
                sub,
                num,
                main: m.name == main,
                state,
                selected: i == self.selected,
            });
            let hit = mouse_area(widget::Space::new().width(w).height(h)).on_press(Msg::Press(i)).interaction(mouse::Interaction::Grab);
            layers = layers.push(pin(hit).x(x).y(y));
        }
        let held_bar = self.drag.as_ref().filter(|d| d.menu_bar).map(|_| self.cursor);
        let moving = self.drag.as_ref().is_some_and(|d| d.moved);
        let table = |pass| {
            Canvas::new(Table { screens: screens.clone(), pal: art::Palette::of(look), wall: self.wall.clone(), held_bar, moving, pass })
                .width(Length::Fill)
                .height(Length::Fill)
        };
        stack![table(art::Pass::Under), table(art::Pass::Over), layers.width(Length::Fill).height(Length::Fill)].into()
    }

    fn apply_bar<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            widgets::small_button(tr("Reverter", "Revert"), Some(Msg::Discard), look),
            widgets::accent_button(tr("Aplicar", "Apply"), Some(Msg::Apply), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }

    pub fn confirming(&self) -> bool {
        self.confirming
    }

    pub fn confirm_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        if !self.confirming {
            return None;
        }
        if widgets::nevoa() {
            return Some(self.confirm_sheet(look));
        }
        let dark = look.dark;
        let accent = look.accent;

        // Authentic macOS Displays squircle app badge (52×52, blue gradient + soft drop shadow)
        let icon: Element<'a, Msg> = widget::icon::icon(crate::icons::whitesur(
            "apps/symbolic/org.gnome.Settings-display-symbolic.svg",
        ))
        .size(26)
        .class(cosmic::theme::Svg::custom(|_| cosmic::iced::widget::svg::Style {
            color: Some(Color::WHITE),
        }))
        .into();
        let top_blue = crate::look::mix(Color::WHITE, accent, 0.28);
        let bot_blue = crate::look::mix(Color::BLACK, accent, 0.14);
        let badge_grad = cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(std::f32::consts::PI))
            .add_stop(0.0, top_blue)
            .add_stop(1.0, bot_blue);
        let badge_rim = Color::from_rgba(1.0, 1.0, 1.0, 0.28);
        let badge_shadow = Color { a: if dark { 0.36 } else { 0.28 }, ..accent };
        let badge = widget::container(icon)
            .center(52)
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Gradient(badge_grad.into())),
                border: Border {
                    radius: 13.0.into(),
                    width: 1.0,
                    color: badge_rim,
                },
                shadow: Shadow {
                    color: badge_shadow,
                    offset: Vector::new(0.0, 6.0),
                    blur_radius: 14.0,
                },
                ..Default::default()
            })));

        // Delicate macOS 3 px rounded countdown track
        let frac = (self.confirm_left as f32 / CONFIRM_SECONDS as f32).clamp(0.0, 1.0);
        let bar_w = 240.0;
        let fill_w = (bar_w * frac).max(0.0);
        let track_bg = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.09)
        };
        let progress = widget::container(
            plain(widget::Space::new(), accent, Border { radius: 1.5.into(), ..Default::default() })
                .width(fill_w)
                .height(3),
        )
        .width(bar_w)
        .height(3)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(track_bg)),
            border: Border { radius: 1.5.into(), ..Default::default() },
            ..Default::default()
        })));

        // Tactile macOS Tahoe pill alert buttons (50/50)
        let sec_bg = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.11) } else { Color::WHITE };
        let sec_hover = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.16) } else { Color::from_rgb8(0xF8, 0xFA, 0xFC) };
        let sec_press = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.08) } else { Color::from_rgb8(0xEE, 0xF1, 0xF5) };
        let sec_border = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.13)
        };
        let sec_fg = look.fg;
        let sec_style = move |bg: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(bg));
            s.border_radius = 999.0.into();
            s.border_width = 1.0;
            s.border_color = sec_border;
            s.text_color = Some(sec_fg);
            s
        };
        let revert_btn = widget::button::custom(
            widget::container(text::<Msg>(tr("Reverter", "Revert"), 13.0, look.fg, Weight::Medium))
                .center_x(Length::Fill)
                .center_y(30),
        )
        .width(Length::Fill)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| sec_style(sec_bg)),
            disabled: Box::new(move |_| sec_style(sec_bg)),
            hovered: Box::new(move |_, _| sec_style(sec_hover)),
            pressed: Box::new(move |_, _| sec_style(sec_press)),
        })
        .on_press(Msg::Revert);

        let hover_acc = crate::look::mix(Color::WHITE, accent, 0.10);
        let press_acc = crate::look::mix(Color::BLACK, accent, 0.12);
        let acc_rim = Color::from_rgba(1.0, 1.0, 1.0, 0.18);
        let acc_style = move |bg: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(bg));
            s.border_radius = 999.0.into();
            s.border_width = 0.5;
            s.border_color = acc_rim;
            s.text_color = Some(Color::WHITE);
            s
        };
        let keep_btn = widget::button::custom(
            widget::container(text::<Msg>(tr("Manter", "Keep Changes"), 13.0, Color::WHITE, Weight::Semibold))
                .center_x(Length::Fill)
                .center_y(30),
        )
        .width(Length::Fill)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| acc_style(accent)),
            disabled: Box::new(move |_| acc_style(accent)),
            hovered: Box::new(move |_, _| acc_style(hover_acc)),
            pressed: Box::new(move |_, _| acc_style(press_acc)),
        })
        .on_press(Msg::Keep);

        let buttons = widget::row::with_children(vec![revert_btn.into(), keep_btn.into()])
            .spacing(8)
            .width(Length::Fill);

        let secs_lbl = self.countdown_words();
        let body = widget::column::with_children(vec![
            badge.into(),
            widget::Space::new().height(6).into(),
            text::<Msg>(tr("Manter estes ajustes de tela?", "Keep these display settings?"), 14.5, look.fg, Weight::Bold).into(),
            label(secs_lbl, 12.0, look.fg_subtle),
            widget::container(progress).padding([8, 0, 10, 0]).into(),
            buttons.into(),
        ])
        .spacing(4)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        // Compact macOS NSAlert sheet geometry (280 px, subtle cool-neutral tint + deep floating shadow)
        let card_bg = if dark { Color::from_rgb8(0x22, 0x26, 0x30) } else { Color::from_rgb8(0xF6, 0xF7, 0xFA) };
        let card_edge = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.12)
        };
        let card_shadow = Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.54 } else { 0.22 });
        let dialog = widget::container(body)
            .width(280)
            .padding(Padding { top: 22.0, right: 20.0, bottom: 18.0, left: 20.0 })
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(card_bg)),
                border: Border { radius: 22.0.into(), width: 1.0, color: card_edge },
                shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 16.0), blur_radius: 42.0 },
                ..Default::default()
            })));

        let scrim_bg = if dark {
            Color::from_rgba(0.0, 0.0, 0.0, 0.46)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.22)
        };
        let backdrop = widget::container(dialog)
            .center(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(scrim_bg)),
                ..Default::default()
            })));
        // Absorb stray clicks/scrolls behind the modal so the page underneath stays intact.
        Some(mouse_area(backdrop).on_press(Msg::Release).into())
    }

    /// A sheet of the page as it is asked for, for a picture of it.
    #[cfg(test)]
    pub(crate) fn stage(&mut self, which: &str) {
        self.confirming = which == "telas";
        self.confirm_left = 9;
    }

    fn countdown_words(&self) -> String {
        if self.confirm_left == 1 {
            tr("Volta sozinho em 1 segundo.", "Reverting automatically in 1 second.").to_string()
        } else if pt() {
            format!("Volta sozinho em {} segundos.", self.confirm_left)
        } else {
            format!("Reverting automatically in {} seconds.", self.confirm_left)
        }
    }

    /// The new look's question, with what is left of the time under it. A
    /// press outside it answers nothing.
    fn confirm_sheet<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        use lume_ui::shell::button::Kind;
        let h = lume_ui::tokens::now().slider.track_height;
        let end = Border { radius: (h / 2.0).into(), ..Default::default() };
        let left = self.confirm_left.min(CONFIRM_SECONDS) as u16;
        let part = |color: Color, seconds: u16| -> Option<Element<'a, Msg>> {
            (seconds > 0).then(|| plain(widget::Space::new(), color, end).width(Length::FillPortion(seconds)).height(h).into())
        };
        let gone = Color::TRANSPARENT;
        let time = widget::row::with_capacity(2).push_maybe(part(look.accent, left)).push_maybe(part(gone, CONFIRM_SECONDS as u16 - left));
        let time = plain(time, look.palette.control.line, end).width(Length::Fill).height(h);
        let body = widget::column::with_children(vec![widgets::sheet_says(self.countdown_words(), look), time.into()]).spacing(12);
        let ask = widgets::question(crate::sections::Section::Displays, tr("Manter estes ajustes de tela?", "Keep these display settings?"), body, look)
            .action(widgets::sheet_button(tr("Reverter", "Revert"), Kind::Neutral, Some(Msg::Revert), look))
            .action(widgets::sheet_button(tr("Manter", "Keep Changes"), Kind::Primary, Some(Msg::Keep), look));
        widgets::sheet(ask, None, 1.0, look)
    }

    /// Under the table: the selected screen, its connector and state, and
    /// the arrangement buttons.
    fn monitor_header<'a>(&'a self, sel: &'a Monitor, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let status = if sel.disabled {
            tr("Desligada", "Off").to_string()
        } else if let Some(src) = &sel.mirror {
            format!("{} {}", tr("Espelha", "Mirroring"), self.screen_label(src))
        } else {
            let on = self.mirrors_of(&sel.name);
            let mut s = tr("Ativa", "Active").to_string();
            if sel.name == self.main_name(ctx) {
                s.push_str(tr(" · principal", " · main"));
            }
            if !on.is_empty() {
                let names: Vec<String> = on.iter().map(|x| self.screen_label(&x.name)).collect();
                s.push_str(&format!(" · {} {}", tr("também em", "shown on"), names.join(", ")));
            }
            s
        };
        let multi = self.pending.iter().filter(|m| !m.disabled && m.mirror.is_none()).count() >= 2;
        let mut items: Vec<Element<'a, Msg>> = vec![
            text::<Msg>(self.screen_label(&sel.name), 13.0, look.fg, Weight::Semibold).wrapping(Wrapping::None).into(),
            widget::container(text::<Msg>(format!("{} · {status}", sel.name), 12.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None))
                .width(Length::Fill)
                .clip(true)
                .into(),
            Self::table_button(tr("Identificar telas", "Identify Displays"), Msg::IdentifyDisplays, look),
        ];
        if multi {
            items.push(Self::table_button(tr("Organizar automaticamente", "Auto-Arrange"), Msg::AutoArrange, look));
            items.push(Self::table_button(tr("Arranjo guiado…", "Guided Arrange…"), Msg::StartArrangeWizard, look));
        }
        widget::row::with_children(items).spacing(8).padding([2, 14, 12, 14]).align_y(Alignment::Center).into()
    }

    /// A button under the table: a small one in the new look.
    fn table_button<'a>(says: &'static str, sends: Msg, look: &Look) -> Element<'a, Msg> {
        use lume_ui::shell::button::{Size as Tall, button};
        if widgets::nevoa() {
            return button(says, look.palette).size(Tall::Small).on_press(sends).view();
        }
        widgets::small_button(says, Some(sends), look)
    }

    /// Those that are off, each with a button that turns it on: whatever the
    /// table shows, and with the keyboard too, which goes to no switch.
    fn off_card<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        let rows = self
            .pending
            .iter()
            .filter(|m| m.disabled)
            .map(|m| {
                let sub = tr(
                    "Desligada. Se ficar preta depois de ligar, aperte o botão do próprio monitor",
                    "Off. If it stays black once turned on, press the display's own power button",
                );
                let on = widgets::small_button(tr("Ligar", "Turn On"), Some(Msg::TurnOn(m.name.clone())), look);
                Self::row_c(format!("{} ({})", self.screen_label(&m.name), m.name), Some((sub.to_string(), look.fg_subtle)), on, look)
            })
            .collect();
        card(rows, look)
    }

    fn row_c<'a>(
        title: impl Into<std::borrow::Cow<'a, str>> + 'a,
        sub: Option<(String, Color)>,
        suffix: Element<'a, Msg>,
        look: &Look,
    ) -> Element<'a, Msg> {
        let (gap, pad) = if widgets::nevoa() { (lume_ui::tokens::now().group.detail_gap, 0) } else { (2.0, 4) };
        let mut left = widget::column::with_capacity(2)
            .spacing(gap)
            .push(text::<Msg>(title, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW));
        if let Some((s, c)) = sub {
            left = left.push(text::<Msg>(s, crate::widgets::FONT_SUB, c, crate::widgets::WEIGHT_BODY)).padding([pad, 0]);
        }
        widget::row::with_children(vec![crate::widgets::words(widget::container(left).width(Length::Fill)), suffix])
            .spacing(12)
            .align_y(Alignment::Center)
            .into()
    }

    fn select<'a>(options: &'a [String], index: Option<usize>, on: fn(usize) -> Msg, look: &Look) -> Element<'a, Msg> {
        crate::widgets::select(options, index, on, look)
    }

    fn monitor_card<'a>(&'a self, sel: &'a Monitor, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let last = self.sel_is_last_active();
        // What is to be known and is no loss: red is for those.
        let notice = if widgets::nevoa() { look.fg_subtle } else { look.palette.danger };
        let enabled_sub = if last {
            (tr("Não dá para desligar a última tela ativa", "Can't turn off the last active display").to_string(), notice)
        } else if sel.disabled {
            (tr("Tela desligada; as janelas foram para outra", "Display is off — windows moved elsewhere").to_string(), look.fg_subtle)
        } else if self.woken.contains(&sel.name) || self.current.iter().any(|m| m.disabled && m.name == sel.name) {
            (tr("Se a tela ficar preta, aperte o botão do próprio monitor", "If the screen stays black, press the display's own power button").to_string(), look.fg_subtle)
        } else {
            (tr("Desligue para parar de usar esta tela", "Turn off to stop using this display").to_string(), look.fg_subtle)
        };
        let sw = lume_ui::shell::switch::switch(!sel.disabled, Msg::Enabled, look.palette);
        let sw: Element<'a, Msg> = if last { sw.disabled().into() } else { sw.into() };
        let mut rows = vec![Self::row_c(tr("Ligada", "Enabled"), Some(enabled_sub), sw, look)];
        if sel.disabled {
            return card(rows, look);
        }

        // Main display.
        let main = self.main_name(ctx);
        let is_main = sel.name == main;
        let can = sel.mirror.is_none();
        let main_sub = if !can {
            tr("Tela espelhada não recebe a barra superior", "A mirrored display can't hold the top bar")
        } else if is_main {
            if ctx.store.str(PRIMARY_KEY, "").is_empty() {
                tr("A barra superior está aqui (automático)", "The top bar is here (automatic)")
            } else {
                tr("A barra superior está aqui", "The top bar is here")
            }
        } else {
            tr("Levar a barra superior para esta tela", "Move the top bar to this display")
        };
        let msw = lume_ui::shell::switch::switch(is_main, Msg::Main, look.palette);
        let msw: Element<'a, Msg> = if can { msw.into() } else { msw.disabled().into() };
        rows.push(Self::row_c(tr("Tela principal", "Main display"), Some((main_sub.to_string(), look.fg_subtle)), msw, look));

        // Mirror.
        let mirror_sub = if let Some(src) = &sel.mirror {
            if pt() {
                format!("Mostra {}, ajustada a esta tela", self.screen_label(src))
            } else {
                format!("Shows {}, scaled to fit this screen", self.screen_label(src))
            }
        } else {
            let on = self.mirrors_of(&sel.name);
            if on.is_empty() {
                tr("Mostrar nesta tela o conteúdo de outra", "Show another display's content on this one").to_string()
            } else {
                let names = on.iter().map(|x| self.screen_label(&x.name)).collect::<Vec<_>>().join(", ");
                format!("{} {names}", tr("Origem de", "Source for"))
            }
        };
        let mirror_idx =
            sel.mirror.as_ref().and_then(|src| self.mirror_names.iter().position(|n| n == src)).map(|j| j + 1).unwrap_or(0);
        rows.push(Self::row_c(
            tr("Espelhar", "Mirror"),
            Some((mirror_sub, look.fg_subtle)),
            Self::select(&self.mirror_labels, Some(mirror_idx), Msg::Mirror, look),
            look,
        ));

        // Resolution and refresh rate.
        let res = self.cur_res();
        let res_idx = if self.resolutions.is_empty() {
            None
        } else {
            Some(self.resolutions.iter().position(|r| *r == res).unwrap_or(0))
        };
        rows.push(Self::row_c(tr("Resolução", "Resolution"), None, Self::select(&self.resolutions, res_idx, Msg::Resolution, look), look));
        let best = self.rate_modes.iter().filter_map(|m| monitors::parse_mode(m)).map(|p| p.refresh).fold(0.0, f64::max);
        let cur = monitors::parse_mode(&sel.mode).map(|p| p.refresh).unwrap_or(0.0);
        let rate_note = (best - cur > 1.0)
            .then(|| {
            let hz = best.round();
            let t = if pt() { format!("{hz} Hz disponível nesta resolução") } else { format!("{hz} Hz is available at this resolution") };
            (t, notice)
        });
        let cur_label = monitors::rate_label(&sel.mode);
        let rate_idx = self.rate_labels.iter().position(|l| *l == cur_label);
        rows.push(Self::row_c(tr("Taxa de atualização", "Refresh rate"), rate_note, Self::select(&self.rate_labels, rate_idx, Msg::Rate, look), look));

        // Scale (a mirror's is its source's).
        let scale_of = match &sel.mirror {
            Some(src) => self.index_of(src).map(|t| self.pending[t].scale),
            None => Some(sel.scale),
        };
        let scale_sub = sel.mirror.as_ref().map(|src| {
            let name = self.screen_label(src);
            let t = if pt() {
                format!("Igual à de {name}: vale para as duas telas")
            } else {
                format!("Shared with {name} — sizes everything on both screens")
            };
            (t, look.fg_subtle)
        });
        rows.push(Self::row_c(
            tr("Escala", "Scale"),
            scale_sub,
            Self::select(&self.scale_labels, Some(scale_of.map(|v| nearest_scale(&self.scales, v)).unwrap_or(0)), Msg::Scale, look),
            look,
        ));

        if sel.mirror.is_none() {
            rows.push(Self::row_c(
                tr("Orientação", "Orientation"),
                None,
                Self::select(&self.transform_labels, Some(sel.transform.min(3) as usize), Msg::Orientation, look),
                look,
            ));
        }

        let pos_title = if sel.mirror.is_some() { tr("Posição quando estendida", "Position when extended") } else { tr("Posição", "Position") };
        let pos = widget::text(format!("{}, {}", sel.x, sel.y))
            .size(13)
            .font(cosmic::iced::Font::MONOSPACE)
            .class(cosmic::style::Text::Color(look.fg_subtle));
        rows.push(Self::row_c(pos_title, None, pos.into(), look));
        card(rows, look)
    }

    fn night_light<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        // A SettingsCard with its own 14 px margins; the switch row, then
        // (lit) a divider and the temperature, 12 px apart.
        let mut rows = vec![Self::row_c(
            tr("Luz noturna", "Night Light"),
            Some((tr("Menos luz azul, cores mais quentes", "Reduce blue light for warmer colors").to_string(), look.fg_subtle)),
            switch(self.night, Msg::NightLight, look),
            look,
        )];
        if self.night && widgets::nevoa() {
            rows.push(widgets::slider_row(
                tr("Temperatura", "Temperature"),
                None,
                format!("{} K", self.temp()),
                widgets::slider(0.0..=1.0, self.intensity, 0.01, Msg::Intensity, None, look),
                0.0,
                look,
            ));
        } else if self.night {
            let temp = widgets::slider_row(
                tr("Temperatura", "Temperature"),
                None,
                format!("{} K", self.temp()),
                widgets::slider(0.0..=1.0, self.intensity, 0.01, Msg::Intensity, None, look),
                0.0,
                look,
            );
            rows.push(widgets::fill(look.row_divider, Length::Fill, 1));
            rows.push(temp);
        }
        if widgets::nevoa() {
            return widgets::group(tr("Luz noturna", "Night Light"), card(rows, look), look);
        }
        // The page's 16 spacing and the title's -8 margin: 8 px.
        widgets::group_gap(tr("Luz noturna", "Night Light"), widgets::card_pad(widget::column::with_children(rows).spacing(12), 14.0, look), 8.0, look)
    }

    // -------------------------------------------------------------------------
    // Multi-Monitor Dock & Shared Edge Studio Cards
    // -------------------------------------------------------------------------

    fn dock_topology_card<'a>(&'a self, dock_cfg: &DockConfig, look: &Look) -> Element<'a, Msg> {
        let stacked = stacked_overlap_pct(&self.hypr_monitors);
        let active_outputs = dock_outputs_for_config(
            dock_cfg,
            &self.hypr_monitors,
            self.hypr_monitors.iter().find(|m| m.focused).map(|m| m.name.as_str()),
        );

        let heading = if let Some((ref upper, ref lower, _, _)) = stacked {
            format!("Live Monitor Topology ({upper} over {lower})")
        } else if !self.hypr_monitors.is_empty() {
            let names: Vec<&str> = self.hypr_monitors.iter().map(|m| m.name.as_str()).collect();
            format!("Live Monitor Topology ({})", names.join(" · "))
        } else {
            "Live Monitor Topology".to_string()
        };

        let subtitle = if stacked.is_some() {
            "Drag the white handles on the shared edge — then hover along the seam to simulate crossing vs. revealing the Dock"
        } else {
            "Live display arrangement showing where the Dock sits on each display"
        };

        let topology = |new: Option<Stage>| DockTopologyCanvas {
            monitors: self.hypr_monitors.clone(),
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
            new,
        };
        if widgets::nevoa() {
            let stage = |pass| {
                Canvas::new(topology(Some(Stage::of(look, self.wall.clone(), pass))))
                    .width(Length::Fill)
                    .height(TOPOLOGY_CANVAS_H)
            };
            let stage = stack![stage(art::Pass::Under), stage(art::Pass::Over)].into();
            let banner = self.dock_sim_banner(dock_cfg, &active_outputs, stacked.as_ref(), look);
            return self.new_topology_card(dock_cfg, &active_outputs, stacked.as_ref(), [heading, subtitle.to_string()], stage, banner, look);
        }
        let header = widget::column::with_children(vec![
            text::<Msg>(heading, 13.5, look.fg, Weight::Semibold).into(),
            text::<Msg>(subtitle, 11.5, look.fg_subtle, Weight::Normal).into(),
        ])
        .spacing(2)
        .width(Length::Fill);

        let canvas_el: Element<'a, Msg> = Canvas::new(topology(None))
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

        let sim_banner = self.dock_sim_banner(dock_cfg, &active_outputs, stacked.as_ref(), look);

        let edge_active = stacked.as_ref().is_some_and(|(upper, _, _, _)| {
            active_outputs.iter().any(|o| o == upper)
                && dock_position_for(dock_cfg, &self.hypr_monitors, upper) == DockPosition::Bottom
                && dock_cfg.split_edge
        });

        let a = dock_cfg.edge_handle_a.min(dock_cfg.edge_handle_b).round();
        let b = dock_cfg.edge_handle_a.max(dock_cfg.edge_handle_b).round();

        let mk_chip = |preset: EdgePreset| -> Element<'a, Msg> {
            let (pa, pb, pinside) = preset.bounds(&self.hypr_monitors);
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
            text::<Msg>(crate::widgets::said("SHARED EDGE ZONE PRESETS", "Shared edge zone presets"), 10.5, look.fg_subtle, Weight::Semibold).into(),
            presets_row1.into(),
            presets_row2.into(),
        ])
        .spacing(6)
        .width(Length::Fill);

        let leg_dot = |color: Color| -> Element<'a, Msg> {
            plain(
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

    /// The card in the new look: the screens on a plate, what the pointer
    /// does, the presets as buttons and what the two colours are.
    #[allow(clippy::too_many_arguments)]
    fn new_topology_card<'a>(
        &'a self,
        cfg: &DockConfig,
        outputs: &[String],
        stacked: Option<&(String, String, f32, f32)>,
        [heading, subtitle]: [String; 2],
        stage: Element<'a, Msg>,
        banner: Element<'a, Msg>,
        look: &Look,
    ) -> Element<'a, Msg> {
        use lume_ui::shell::button::{Kind, Size as Tall, button};
        let set = lume_ui::tokens::now();
        let plate = Border { radius: set.control.radius.into(), ..Border::default() };
        let header = widget::column::with_children(vec![
            widgets::styled::<Msg>(heading, Style::Headline, false, look.fg).into(),
            widgets::styled::<Msg>(subtitle, Style::Subheadline, false, look.fg_subtle).into(),
        ])
        .spacing(set.group.detail_gap);

        // The one in use, when the edge is split at all.
        let split = stacked.is_some_and(|(upper, ..)| {
            outputs.contains(upper) && dock_position_for(cfg, &self.hypr_monitors, upper) == DockPosition::Bottom && cfg.split_edge
        });
        let ends = [cfg.edge_handle_a.min(cfg.edge_handle_b).round(), cfg.edge_handle_a.max(cfg.edge_handle_b).round()];
        let preset = |p: EdgePreset| -> Element<'a, Msg> {
            let (a, b, inside) = p.bounds(&self.hypr_monitors);
            let on = split && (ends[0] - a).abs() <= 1.0 && (ends[1] - b).abs() <= 1.0 && cfg.edge_dock_inside == inside;
            button(p.label(), look.palette)
                .size(Tall::Small)
                .kind(if on { Kind::Chosen } else { Kind::Neutral })
                .width(Length::FillPortion(1))
                .on_press_maybe(cfg.split_edge.then_some(Msg::DockEdgePreset(p)))
                .view()
        };
        let line = |of: Vec<Element<'a, Msg>>| widget::row::with_children(of).spacing(6).width(Length::Fill).into();
        let presets = widget::column::with_children(vec![
            widgets::styled::<Msg>("Shared edge zone presets", Style::Subheadline, true, look.fg_subtle).into(),
            line(vec![preset(EdgePreset::CenterDock), preset(EdgePreset::CenterPass), preset(EdgePreset::LeftDock)]),
            line(vec![preset(EdgePreset::RightDock), preset(EdgePreset::NonOverlap)]),
        ])
        .spacing(6);

        let is = |tone: Tone, name: &'static str, does: String| -> Element<'a, Msg> {
            let side = 10.0;
            let mark = plain(widget::Space::new(), tone.mark(look), Border { radius: (side * 0.3).into(), ..Border::default() });
            widget::row::with_children(vec![
                mark.width(side).height(side).into(),
                widgets::styled::<Msg>(name, Style::Callout, true, look.fg).into(),
                widgets::styled::<Msg>(does, Style::Callout, false, look.fg_subtle).into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        };
        let lower = stacked.map_or("lower display", |(_, lower, ..)| lower.as_str());
        let legend = widget::row::with_children(vec![
            is(Tone::Dock, "Dock Trigger Zone", "— reveals Dock".into()),
            is(Tone::Pass, "Pass-Through Zone", format!("— crosses freely to {lower}")),
        ])
        .spacing(16)
        .wrap()
        .vertical_spacing(4.0);

        let col = widget::column::with_children(vec![
            header.into(),
            plain(stage, look.palette.control.fill, plate).width(Length::Fill).into(),
            banner,
            presets.into(),
            fill(look.row_divider, Length::Fill, 1),
            legend.into(),
        ])
        .spacing(12)
        .width(Length::Fill);
        widgets::card_pad(col, 14.0, look)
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

        let (badge_text, tone, desc, readout) = if let Some((upper, lower, ov_start, ov_end)) = stacked {
            let show_upper = active_outputs.iter().any(|o| o == upper);
            let pos = dock_position_for(dock_cfg, &self.hypr_monitors, upper);
            let upper_w = self
                .hypr_monitors
                .iter()
                .find(|m| &m.name == upper)
                .map(|m| m.logical_size().0)
                .unwrap_or(1920.0);

            if !show_upper {
                (
                    "Pass-Through".to_string(),
                    Tone::Pass,
                    format!("Dock disabled on {upper} — 100% of bottom edge crosses freely to {lower}."),
                    "100% Pass".to_string(),
                )
            } else if pos.is_vertical() {
                (
                    "Sidebar Mode".to_string(),
                    Tone::Apart,
                    format!("{upper} Dock sits on the {} — 100% of bottom edge crosses freely to {lower}.", pos.as_key()),
                    "100% Pass".to_string(),
                )
            } else if !dock_cfg.split_edge {
                (
                    "Full Edge".to_string(),
                    Tone::Apart,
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
                    let spans = dock_trigger_spans(dock_cfg, &self.hypr_monitors, upper, upper_w);
                    let in_dock = spans.iter().any(|&(s, e)| x_px >= s && x_px <= e);
                    let in_overlap = pct >= *ov_start && pct <= *ov_end;
                    if in_dock {
                        (
                            format!("Dock Trigger · {}%", pct.round() as i32),
                            Tone::Dock,
                            format!("Cursor at {}% catches pointer & reveals {upper} Dock.", pct.round() as i32),
                            range_str,
                        )
                    } else if in_overlap {
                        (
                            format!("Pass → {lower} · {}%", pct.round() as i32),
                            Tone::Pass,
                            format!("Cursor at {}% crosses straight down into {lower}.", pct.round() as i32),
                            range_str,
                        )
                    } else {
                        (
                            format!("Edge Free · {}%", pct.round() as i32),
                            Tone::Pass,
                            format!("Cursor at {}% is outside {lower} overlap (stops naturally).", pct.round() as i32),
                            range_str,
                        )
                    }
                } else {
                    (
                        "Ready".to_string(),
                        Tone::Dock,
                        format!("Hover across the seam between {upper} and {lower} to simulate cursor behavior."),
                        range_str,
                    )
                }
            }
        } else {
            (
                "Active".to_string(),
                Tone::Dock,
                "No vertically stacked monitors detected — bottom edge behaves as a single Dock edge.".to_string(),
                if dock_cfg.edge_dock_inside {
                    format!("Dock {}%–{}%", a as i32, b as i32)
                } else {
                    format!("Pass {}%–{}%", a as i32, b as i32)
                },
            )
        };

        if widgets::nevoa() {
            let set = lume_ui::tokens::now();
            let page = look.palette.window.page;
            let chip = plain(
                widgets::styled::<Msg>(badge_text, Style::Footnote, true, tone.ink(look, page)).wrapping(Wrapping::None),
                page,
                Border { radius: set.control.radius_tiny.into(), ..Border::default() },
            )
            .padding([2, 8]);
            let says = widgets::styled::<Msg>(desc, Style::Callout, false, look.fg).wrapping(Wrapping::WordOrGlyph).width(Length::Fill);
            let read = lume_ui::text::mono(readout, Style::Caption)
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle));
            let line = widget::row::with_children(vec![chip.into(), says.into(), read.into()]).spacing(10).align_y(Alignment::Center);
            return plain(line, look.palette.control.fill, Border { radius: set.control.radius.into(), ..Border::default() })
                .padding([8, 12])
                .width(Length::Fill)
                .into();
        }

        let badge_color = tone.color(look);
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
        let mode_select = Self::select(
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
                    primary_monitor_name(&self.hypr_monitors)
                        .and_then(|p| self.specific_display_names.iter().position(|n| n == p))
                })
                .or_else(|| (!self.specific_display_names.is_empty()).then_some(0));
            let target_select = Self::select(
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

        let pos_seg = widgets::segmented_control(
            &[
                (DockPosition::Bottom, "Bottom"),
                (DockPosition::Left, "Left Sidebar"),
                (DockPosition::Right, "Right Sidebar"),
            ],
            dock_cfg.primary_position,
            Msg::DockPrimaryPosition,
            true,
            look,
        );
        rows.push(row(
            "Primary display Dock position",
            Some("Choose Bottom or turn the primary Dock into a vertical Sidebar when a display sits below it".into()),
            container(pos_seg).width(Length::Fixed(310.0)),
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
            let side_seg = widgets::segmented_control(
                &[
                    (DockPosition::Left, "Left Sidebar"),
                    (DockPosition::Right, "Right Sidebar"),
                ],
                dock_cfg.auto_sidebar_side,
                Msg::DockAutoSidebarSide,
                true,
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
        let barrier_select = Self::select(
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
        let release = event::listen_with(|e, _, _| match e {
            cosmic::iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Msg::Release),
            _ => None,
        });
        if self.confirming {
            let keys = event::listen_with(|e, _, _| answer(&e));
            return Subscription::batch([release, keys]);
        }
        // lume-comp pushes its state on every change, so the page hears a
        // mode, scale or mirror change made elsewhere without asking; the
        // stream stays through a drag (a read then leaves the drag alone), so
        // a drag does not connect again. Hyprland emits no event for one:
        // re-read (over the socket, no process) every 2 s, but not mid-drag.
        let changes = if hypr::is_lume_comp() {
            Subscription::run_with(self.follow_focus, lume_comp_monitors)
        } else if self.drag.is_some() || self.dock_edge_drag.is_some() {
            return release;
        } else {
            cosmic::iced::time::every(Duration::from_secs(2)).map(|_| Msg::Refresh)
        };
        // lume-universal's state (paused for Sidecar, …): its file, looked
        // at every 2 s while the Android tab is shown (a stat when unchanged).
        let state = if self.tab == DisplaysTab::Android {
            cosmic::iced::time::every(Duration::from_secs(2)).map(|_| Msg::Universal(universal::Msg::Tick))
        } else {
            Subscription::none()
        };
        Subscription::batch([release, changes, state])
    }
}

// =============================================================================
// Interactive Multi-Monitor Dock & Shared Edge Canvas
// =============================================================================

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    Path::rounded_rectangle(Point::new(x, y), Size::new(w.max(0.5), h.max(0.5)), Radius::from(r))
}

/// What a stretch of the shared edge does, and its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// It calls the Dock.
    Dock,
    /// It lets the pointer through.
    Pass,
    /// The Dock is elsewhere, or takes it all.
    Apart,
}

impl Tone {
    /// Today's.
    fn color(self, look: &Look) -> Color {
        match self {
            Tone::Dock => look.accent,
            Tone::Pass => Color::from_rgb8(0x16, 0xA3, 0x4A),
            Tone::Apart => Color::from_rgb8(0xD9, 0x77, 0x06),
        }
    }

    /// The new look's, for something drawn: seen on a card.
    fn mark(self, look: &Look) -> Color {
        match self {
            Tone::Dock => widgets::chosen_ink(look),
            Tone::Pass => look.palette.success,
            Tone::Apart => look.palette.warn,
        }
    }

    /// The new look's, for words on `plate`.
    fn ink(self, look: &Look, plate: Color) -> Color {
        match self {
            Tone::Dock => look.palette.on_soft(look.accent, plate),
            _ => self.mark(look),
        }
    }
}

/// The new look's screens: over what they are, and in which colours.
#[derive(Clone, PartialEq)]
struct Stage {
    pal: art::Palette,
    wall: Option<art::Wall>,
    pass: art::Pass,
    /// The stage's plate on the card, whole.
    ground: Color,
    dock: Color,
    through: Color,
    /// A name's plate, and what is written in it of the main screen's.
    page: Color,
    main: Color,
    knob: Color,
    /// The mark on a handle, light in both themes.
    grip: Color,
    shade: Color,
}

impl Stage {
    fn of(look: &Look, wall: Option<art::Wall>, pass: art::Pass) -> Stage {
        let c = &look.palette.control;
        let page = look.palette.window.page;
        Stage {
            pal: art::Palette::of(look),
            wall,
            pass,
            ground: crate::look::mix(Color { a: 1.0, ..c.fill }, look.card_bg, c.fill.a),
            dock: Tone::Dock.mark(look),
            through: Tone::Pass.mark(look),
            page,
            main: Tone::Dock.ink(look, page),
            knob: c.knob_base,
            grip: Look::new(false, look.accent).palette.on_soft(look.accent, c.knob_base),
            shade: c.shadow,
        }
    }
}

/// The room of what is written beside a screen, and how far from it.
const BESIDE: f32 = 176.0;
const BESIDE_GAP: f32 = 16.0;

#[derive(Clone, PartialEq)]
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
    /// The new look's, `None` in today's.
    new: Option<Stage>,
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
    /// Whether the screens are one over the other, with room at their side
    /// for what is written of each.
    fn beside(&self) -> bool {
        let spans: Vec<(f32, f32)> = self.monitors.iter().map(|m| (m.y as f32, m.y as f32 + m.logical_size().1)).collect();
        self.new.is_some() && spans.iter().enumerate().all(|(i, a)| spans[..i].iter().all(|b| a.1 <= b.0 || b.1 <= a.0))
    }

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
        let beside = if self.beside() { BESIDE + BESIDE_GAP } else { 0.0 };
        let avail_w = (size.width - pad_x * 2.0 - beside).max(40.0);
        let avail_h = (size.height - pad_y * 2.0).max(40.0);
        let scale = (avail_w / span_w).min(avail_h / span_h);
        let used_w = span_w * scale;
        let used_h = span_h * scale;
        let ox = (size.width - used_w - beside) * 0.5;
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

/// What a screen is for the Dock: where it has it, if it does.
fn dock_tag(primary: bool, dock: Option<DockPosition>, split: bool) -> &'static str {
    match (primary, dock) {
        (true, None) => "Primary · Dock Off",
        (false, None) => "Secondary · No Dock",
        (true, Some(DockPosition::Bottom)) if split => "Primary · Bottom (Split Edge)",
        (true, Some(DockPosition::Bottom)) => "Primary · Dock: Bottom",
        (true, Some(DockPosition::Left)) => "Primary · Left Sidebar",
        (true, Some(DockPosition::Right)) => "Primary · Right Sidebar",
        (false, Some(DockPosition::Bottom)) => "Secondary · Dock: Bottom",
        (false, Some(DockPosition::Left)) => "Secondary · Left Sidebar",
        (false, Some(DockPosition::Right)) => "Secondary · Right Sidebar",
    }
}

impl DockTopologyCanvas {
    /// The screens in the new look, what is written of each beside it or on
    /// it, and the edge two of them share.
    fn paint(&self, frame: &mut Frame<cosmic::Renderer>, size: Size, stage: &Stage, held: Option<u8>) {
        let rects = self.monitor_rects(size);
        let seam = self.active_seam(size);
        let primary = primary_monitor_name(&self.monitors);
        let beside = self.beside();
        // What the pointer on the edge does: the Dock of this one, or on to that.
        let does = seam.as_ref().zip(self.hover_pct).and_then(|(s, pct)| {
            let at = pct / 100.0 * s.upper_logical_w;
            let calls = dock_trigger_spans(&self.dock_cfg, &self.monitors, &s.upper_name, s.upper_logical_w);
            if calls.iter().any(|&(from, to)| at >= from && at <= to) {
                Some((s.upper_name.as_str(), stage.dock))
            } else {
                (pct >= s.overlap_start_pct && pct <= s.overlap_end_pct).then_some((s.lower_name.as_str(), stage.through))
            }
        });
        for (m, rect) in &rects {
            let split = seam.as_ref().is_some_and(|s| s.upper_name == m.name);
            let dock = self.active_outputs.contains(&m.name).then(|| dock_position_for(&self.dock_cfg, &self.monitors, &m.name));
            let side = dock.map(|at| match at {
                DockPosition::Bottom => (art::Side::Foot, if split { SEAM_H / 2.0 } else { 0.0 }),
                DockPosition::Left => (art::Side::Left, 0.0),
                DockPosition::Right => (art::Side::Right, 0.0),
            });
            let ring = does.filter(|(name, _)| *name == m.name).map(|(_, color)| color);
            art::plain_screen(frame, *rect, &art::Plain { ground: stage.ground, dock: side, ring }, &stage.pal, stage.wall.as_ref(), stage.pass);
            if stage.pass == art::Pass::Over {
                let main = primary == Some(m.name.as_str());
                self.write_of(frame, m, *rect, dock_tag(main, dock, split), if main { stage.main } else { stage.pal.fg }, beside, stage);
            }
        }
        if let (Some(s), art::Pass::Over) = (seam, stage.pass) {
            self.paint_seam(frame, &s, stage, held);
        }
    }

    /// The name of a screen, its mode and what it is for the Dock.
    #[allow(clippy::too_many_arguments)]
    fn write_of(&self, frame: &mut Frame<cosmic::Renderer>, m: &hypr::Monitor, r: Rectangle, tag: &str, ink: Color, beside: bool, stage: &Stage) {
        let set = lume_ui::tokens::now();
        let px = |style: Style| style.token(set).size;
        let (lw, lh) = m.logical_size();
        let mode = format!("{}×{} @ {:.2}× ({}×{})", m.width, m.height, m.scale, lw.round() as i32, lh.round() as i32);
        let tag_w = art::text_w(tag, px(Style::Footnote), Style::Footnote.emphasized_weight()) + 16.0;
        let mid = r.center_y();
        let x = if beside {
            r.x + r.width + BESIDE_GAP
        } else {
            // On the wallpaper: a plate of the card's under the words.
            let (w, h) = (BESIDE + 20.0, 70.0);
            if w > r.width - 8.0 || h > r.height - 16.0 {
                // Too small for it all: the name alone.
                let (w, h) = (art::text_w(&m.name, px(Style::Subheadline), Style::Subheadline.emphasized_weight()) + 16.0, 19.0);
                if w < r.width - 8.0 && h < r.height - 16.0 {
                    let center = r.center();
                    frame.fill(&art::rr(center.x - w / 2.0, mid - h / 2.0, w, h, h / 2.0), stage.pal.card);
                    art::label(frame, &m.name, center, px(Style::Subheadline), stage.pal.fg, Style::Subheadline.emphasized_weight(), Horizontal::Center);
                }
                return;
            }
            let x = r.center_x() - w / 2.0;
            frame.fill(&art::rr(x, mid - h / 2.0, w, h, set.control.radius), stage.pal.card);
            x + 10.0
        };
        art::label(frame, &m.name, Point::new(x, mid - 18.5), px(Style::Headline), stage.pal.fg, Style::Headline.weight(), Horizontal::Left);
        frame.fill_text(canvas::Text {
            content: mode,
            position: Point::new(x, mid - 2.0),
            color: stage.pal.fg_subtle,
            size: Pixels(px(Style::Caption)),
            font: Style::Caption.font_mono(),
            align_x: Horizontal::Left.into(),
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });
        let h = 17.0;
        frame.fill(&art::rr(x, mid + 18.0 - h / 2.0, tag_w, h, 7.0), stage.page);
        art::label(frame, tag, Point::new(x + 8.0, mid + 18.0), px(Style::Footnote), ink, Style::Footnote.emphasized_weight(), Horizontal::Left);
    }

    /// The shared edge: what each stretch of it does, and its two handles.
    fn paint_seam(&self, frame: &mut Frame<cosmic::Renderer>, s: &SeamGeometry, stage: &Stage, held: Option<u8>) {
        let (xa, xb) = self.handle_positions(s);
        let (out, within) = if self.dock_cfg.edge_dock_inside { (stage.through, stage.dock) } else { (stage.dock, stage.through) };
        let top = s.y - SEAM_H / 2.0;
        frame.fill(&art::rr(s.x, top, s.width, SEAM_H, SEAM_H / 2.0), out);
        if xb - xa > 1.0 {
            // Square where the other colour goes on, round at the edge's ends.
            let end = |at: f32, of: f32| if (at - of).abs() < 0.5 { SEAM_H / 2.0 } else { 0.0 };
            let (left, right) = (end(xa, s.x), end(xb, s.x + s.width));
            let round = Radius { top_left: left, bottom_left: left, top_right: right, bottom_right: right };
            frame.fill(&Path::rounded_rectangle(Point::new(xa, top), Size::new(xb - xa, SEAM_H), round), within);
        }
        if let Some(pct) = self.hover_pct {
            let at = Point::new(s.x + pct.clamp(0.0, 100.0) / 100.0 * s.width, s.y);
            frame.fill(&Path::circle(at, 5.0), stage.pal.card);
            frame.fill(&Path::circle(at, 3.5), stage.pal.fg);
        }
        for (i, x) in [(0u8, xa), (1, xb)] {
            let (w, h) = if held == Some(i) { (16.0, 24.0) } else { (14.0, 22.0) };
            let x = x.clamp(s.x + w / 2.0, (s.x + s.width - w / 2.0).max(s.x + w / 2.0));
            let (left, top) = (x - w / 2.0, s.y - h / 2.0);
            frame.fill(&art::rr(left - 0.5, top + 0.5, w + 1.0, h + 1.0, 5.5), stage.shade);
            frame.fill(&art::rr(left, top, w, h, 5.0), stage.knob);
            frame.fill(&art::rr(x - 1.0, s.y - 5.0, 2.0, 10.0, 1.0), stage.grip);
        }
    }
}

/// How thick the shared edge is drawn in the new look.
const SEAM_H: f32 = 12.0;

/// The topology's state: the handle held (0 = A, 1 = B), and the drawing,
/// kept until the monitors, the dock, the hover, the look or the hold change.
#[derive(Default)]
struct Topology {
    dragging: Option<u8>,
    drawn: Drawn<(DockTopologyCanvas, Option<u8>)>,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for DockTopologyCanvas {
    type State = Topology;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Msg>> {
        // Two canvases in the new look: the events are the upper one's.
        if self.new.as_ref().is_some_and(|stage| stage.pass == art::Pass::Under) {
            return None;
        }
        let seam = self.active_seam(bounds.size());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let (Some(seam), Some(pos)) = (seam.as_ref(), cursor.position_over(bounds)) {
                    let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                    if let Some(which) = self.hit_handle(seam, local) {
                        state.dragging = Some(which);
                        let pct = (((local.x - seam.x) / seam.width) * 100.0).clamp(0.0, 100.0);
                        return Some(Action::publish(Msg::DockEdgeDrag(which, pct)).and_capture());
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let (Some(which), Some(seam), Some(pos)) = (state.dragging, seam.as_ref(), cursor.position()) {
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
                if state.dragging.is_none() && self.hover_pct.is_some() {
                    return Some(Action::publish(Msg::DockEdgeHover(None)));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging.take().is_some() {
                    return Some(Action::publish(Msg::DockEdgeDragDone).and_capture());
                }
            }
            _ => {}
        }
        None
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging.is_some() {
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
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let dragging = state.dragging;
        if let Some(stage) = self.new.as_ref().filter(|_| !self.monitors.is_empty()) {
            return vec![state.drawn.draw(renderer, bounds.size(), (self.clone(), dragging), |frame| self.paint(frame, bounds.size(), stage, dragging))];
        }
        vec![state.drawn.draw(renderer, bounds.size(), (self.clone(), dragging), |frame| {
            let w = bounds.width;
            let h = bounds.height;

            // Clean Tahoe blueprint backdrop
            if self.new.is_none() {
                frame.fill_rectangle(Point::ORIGIN, bounds.size(), self.content_bg);
                frame.fill(
                    &Path::circle(Point::new(w * 0.5, 0.0), w * 0.42),
                    Color { a: if self.dark { 0.12 } else { 0.08 }, ..self.accent },
                );
            } else if self.new.as_ref().is_some_and(|stage| stage.pass == art::Pass::Under) {
                return;
            }

            let rects = self.monitor_rects(bounds.size());
            if rects.is_empty() {
                frame.fill_text(canvas::Text {
                    content: "Waiting for live display topology…".to_string(),
                    position: Point::new(w * 0.5, h * 0.5),
                    color: self.fg_subtle,
                    size: Pixels(12.0),
                    font: widgets::font(Weight::Medium),
                    align_x: Horizontal::Center.into(),
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
                return;
            }

            let seam = self.active_seam(bounds.size());
            let primary = primary_monitor_name(&self.monitors);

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

                let tag = dock_tag(is_primary, has_dock.then_some(pos), is_seam_upper);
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

                if has_dock {
                    let peek = is_seam_upper && !is_dock_triggered;
                    self.draw_mini_dock(frame, *rect, pos, peek, is_dock_triggered);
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

                frame.fill(&rounded_rect(s.x, track_y, s.width, track_h, track_h * 0.5), out_c);
                if xb - xa > 1.0 {
                    frame.fill(
                        &rounded_rect(
                            xa,
                            track_y,
                            xb - xa,
                            track_h,
                            if a_frac <= 0.01 || b_frac >= 0.99 { track_h * 0.5 } else { 2.0 },
                        ),
                        in_c,
                    );
                }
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
                    let is_drag = dragging == Some(idx);
                    let hw = if is_drag { 16.0 } else { 14.0 };
                    let hh = if is_drag { 24.0 } else { 22.0 };
                    let hx = hx_raw.clamp(s.x + hw * 0.5, (s.x + s.width - hw * 0.5).max(s.x + hw * 0.5));
                    let rx = hx - hw * 0.5;
                    let ry = s.y - hh * 0.5;

                    frame.fill(
                        &rounded_rect(rx, ry + 1.5, hw, hh, 5.5),
                        Color::from_rgba(0.0, 0.0, 0.0, 0.28),
                    );
                    frame.fill(&rounded_rect(rx, ry, hw, hh, 5.5), Color::WHITE);
                    frame.stroke(
                        &rounded_rect(rx, ry, hw, hh, 5.5),
                        Stroke::default().with_color(self.accent).with_width(2.0),
                    );
                    frame.fill(
                        &rounded_rect(hx - 1.0, s.y - 5.0, 2.0, 10.0, 1.0),
                        self.accent,
                    );
                }
            }
        })]
    }
}

/// A screen on the arrangement table.
#[derive(Debug, Clone, PartialEq)]
struct TableScreen {
    rect: Rectangle,
    label: String,
    sub: String,
    num: usize,
    main: bool,
    state: art::ScreenState,
    selected: bool,
}

/// The arrangement table: dots, screens and, while it is dragged, the menu bar.
#[derive(Clone, PartialEq)]
struct Table {
    screens: Vec<TableScreen>,
    pal: art::Palette,
    wall: Option<art::Wall>,
    held_bar: Option<Point>,
    /// A screen or the menu bar is being dragged.
    moving: bool,
    pass: art::Pass,
}

impl Table {
    /// One pass of the table into `frame`, `size` big.
    fn paint(&self, frame: &mut Frame<cosmic::Renderer>, size: Size, pass: art::Pass) {
        let pal = &self.pal;
        if pass == art::Pass::Under {
            frame.fill(&art::rr(0.0, 0.0, size.width, size.height, 12.0), pal.table());
            art::dots(frame, Rectangle::new(Point::ORIGIN, size), pal);
        }
        // The selected one last, so that its ring is not covered.
        let mut order: Vec<&TableScreen> = self.screens.iter().collect();
        order.sort_by_key(|s| s.selected);
        for s in order {
            let main = s.main && self.held_bar.is_none();
            let screen = art::Screen { label: &s.label, sub: Some(&s.sub), num: s.num, main, state: s.state, selected: s.selected };
            art::screen(frame, s.rect, &screen, pal, self.wall.as_ref(), pass);
        }
        if let Some(p) = self.held_bar.filter(|_| pass == art::Pass::Over) {
            let w = 46.0;
            let bar = art::rr(p.x - w / 2.0, p.y - 3.0, w, 6.0, 3.0);
            // The same material as the menu bar on the main screen.
            frame.fill(&bar, pal.menu_bar());
            frame.stroke(&bar, Stroke::default().with_color(pal.accent).with_width(1.2));
        }
    }
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for Table {
    type State = (Drawn<Table>, art::Raster<Table>);

    fn draw(&self, state: &Self::State, renderer: &cosmic::Renderer, _theme: &cosmic::Theme, bounds: Rectangle, _cursor: mouse::Cursor) -> Vec<Geometry<cosmic::Renderer>> {
        let size = bounds.size();
        // Smooth edges: the whole table (both passes) as one image, on the
        // Under canvas; the Over one is left empty. Dragged, as paths.
        if self.moving {
            state.1.forget();
        } else if art::raster_available(renderer) {
            if self.pass == art::Pass::Over {
                return Vec::new();
            }
            let key = Table { pass: art::Pass::Under, ..self.clone() };
            if let Some(image) = state.1.draw(renderer, size, key, |frame, pass| self.paint(frame, size, pass)) {
                return vec![image];
            }
        }
        vec![state.0.draw(renderer, size, self.clone(), |frame| self.paint(frame, size, self.pass))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hypr_mon(name: &str, x: i32, y: i32, w: i32, h: i32, scale: f64) -> hypr::Monitor {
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

    /// The page itself, just opened: the panel, which is in the middle, is
    /// turned on, or one that mirrors it stops. All are back where they were put.
    #[test]
    fn turning_one_on_or_off_the_mirror_brings_the_others_home() {
        use monitors::lume_wm::{WmOutput, WmOutputMode, WmState};
        let dir = crate::harness::sandbox();
        let put = [("eDP-7", 1920), ("HDMI-A-7", 0), ("DP-77", 3840)];
        let path = monitors::lume_config_path();
        assert!(path.starts_with(&dir), "never the file of who runs this: {}", path.display());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let specs: Vec<Spec> = put
            .iter()
            .map(|(name, x)| Spec { name: (*name).into(), mode: "1920x1080@60.00Hz".into(), x: *x, y: 0, scale: 1.0, transform: 0, disabled: false, mirror: None })
            .collect();
        std::fs::write(&path, serde_json::to_string(&specs).unwrap()).unwrap();
        let out = |name: &str, x: i32| WmOutput {
            name: name.into(),
            x,
            width: 1920,
            height: 1080,
            refresh_hz: 60.0,
            scale: 1.0,
            modes: vec![WmOutputMode { width: 1920, height: 1080, refresh_mhz: 60_000 }],
            ..Default::default()
        };
        let told = |outputs, off, mirrored| WmState {
            compositor: "lume-comp".into(),
            outputs,
            outputs_off: Some(off),
            outputs_asleep: Some(Vec::new()),
            outputs_mirrored: Some(mirrored),
            ..Default::default()
        };
        // Without the panel, or with the first one on it, the others moved.
        let dark = told(vec![out("HDMI-A-7", 0), out("DP-77", 1920)], vec![out("eDP-7", 0)], Vec::new());
        let mirrors = told(vec![out("eDP-7", 0), out("DP-77", 1920)], Vec::new(), vec![WmOutput { mirror: Some("eDP-7".into()), ..out("HDMI-A-7", 0) }]);
        for (state, which, msg) in [(dark, "eDP-7", Msg::Enabled(true)), (mirrors, "HDMI-A-7", Msg::Mirror(0))] {
            let mut ctx = Ctx {
                store: Store::open(dir.join("displays-homes.json")),
                look: Look::new(true, Color::WHITE),
                goto: None,
                page_scroll: super::super::PageScroll::default(),
            };
            let (mut page, _reads) = Page::new(&ctx);
            let _ = page.update(Msg::Read(monitors::monitors_at_home(&state), None), &mut ctx);
            page.selected = page.index_of(which).unwrap();
            let _ = page.update(msg, &mut ctx);
            for (name, x) in put {
                let m = page.pending.iter().find(|m| m.name == name).unwrap();
                assert_eq!((m.x, m.y, m.disabled, m.mirror.as_deref()), (x, 0, false, None), "{name}, after {which}");
            }
        }
        let _ = std::fs::remove_file(path);
    }

    /// One that is off, told as `lume-comp` tells it: with no size, and with the
    /// lit ones moved to where it was.
    #[test]
    fn one_that_is_off_has_a_size_and_a_place_of_its_own() {
        let mode = |w: u32, h: u32| format!("{w}x{h}@60.00Hz");
        let screen = |name: &str, x, y, w, h| Monitor { name: name.into(), x, y, width: w, height: h, scale: 1.0, mode: mode(w, h), modes: vec![mode(w, h)], ..Default::default() };
        let off = |name: &str, x, y, mode: String| Monitor { width: 0, height: 0, disabled: true, mode, ..screen(name, x, y, 1920, 1200) };
        let dir = crate::harness::sandbox();
        let mut ctx = Ctx {
            store: Store::open(dir.join("displays-off.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: super::super::PageScroll::default(),
        };
        let overlaps = |page: &Page| {
            let at = page.places();
            let boxes: Vec<_> = page.pending.iter().zip(&at).map(|(m, &(x, y))| {
                let (w, h) = monitors::box_size(&page.pending, m);
                assert!(w >= 640 && h >= 360, "{}: {w}x{h}", m.name);
                monitor_solver::MonitorBox::new(x, y, w, h)
            }).collect();
            (0..boxes.len()).any(|i| (0..i).any(|j| boxes[i].overlaps(boxes[j])))
        };
        // Beside the others, over one of them, two in one place, and with no known mode.
        for (dp, sidecar) in [((1920, 1502), (9000, 0)), ((100, 100), (100, 100)), ((0, 0), (1920, 1502))] {
            let (mut page, _reads) = Page::new(&ctx);
            let told = vec![
                screen("eDP-1", 0, 0, 1920, 1200),
                screen("HDMI-A-1", 1920, 62, 2560, 1440),
                off("DP-2", dp.0, dp.1, mode(1920, 1200)),
                off("DP-3", sidecar.0, sidecar.1, "preferred".into()),
            ];
            let _ = page.update(Msg::Read(told.clone(), None), &mut ctx);
            assert!(!overlaps(&page), "{dp:?}, {sidecar:?}");
            // Pressed it is chosen, and nothing moves.
            page.cursor = Point::new(100.0, 100.0);
            let _ = page.update(Msg::Press(2), &mut ctx);
            let _ = page.update(Msg::Release, &mut ctx);
            assert_eq!((page.selected, page.dirty()), (2, false));
            assert_eq!((page.pending[2].x, page.pending[2].y), dp);
            // On, it is in its mode and of its size.
            let _ = page.update(Msg::TurnOn("DP-2".into()), &mut ctx);
            let on = page.pending[2].clone();
            assert_eq!((on.disabled, on.width, on.height, on.mode), (false, 1920, 1200, mode(1920, 1200)));
            assert!(page.dirty() && !overlaps(&page));
            assert!(page.woken.is_empty());
            let mut lit = told;
            lit[2] = screen("DP-2", dp.0, dp.1, 1920, 1200);
            let _ = page.update(Msg::Read(lit, None), &mut ctx);
            assert_eq!(page.woken, ["DP-2"]);
        }
    }

    /// Enter held on Apply goes on into the countdown, and is not its answer.
    #[test]
    fn a_key_that_is_held_does_not_keep_the_change() {
        use keyboard::key::{Code, Named, Physical};
        let press = |key, code, repeat, modifiers| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(key),
                modified_key: keyboard::Key::Named(key),
                physical_key: Physical::Code(code),
                location: keyboard::Location::Standard,
                modifiers,
                text: None,
                repeat,
            })
        };
        let none = keyboard::Modifiers::empty();
        assert!(matches!(answer(&press(Named::Enter, Code::Enter, false, none)), Some(Msg::Keep)));
        assert!(matches!(answer(&press(Named::Escape, Code::Escape, false, none)), Some(Msg::Revert)));
        assert!(answer(&press(Named::Enter, Code::Enter, true, none)).is_none());
        assert!(answer(&press(Named::Escape, Code::Escape, true, none)).is_none());
        assert!(answer(&press(Named::Enter, Code::Enter, false, keyboard::Modifiers::CTRL)).is_none());
    }

    /// One that mirrors, with its home where its source is: both are seen.
    #[test]
    fn one_that_mirrors_is_drawn_beside_its_source() {
        let screen = |name: &str, x| Monitor { name: name.into(), x, width: 1920, height: 1080, scale: 1.0, ..Default::default() };
        let mirror = |x| Monitor { mirror: Some("eDP-1".into()), ..screen("DP-2", x) };
        for (home, drawn) in [(0, 1920 + APART), (500, 1920 + APART), (1920, 1920)] {
            let both = [screen("eDP-1", 0), mirror(home)];
            assert_eq!(apart(&both, &[(0, 0), (home, 0)]), [(0, 0), (drawn, 0)], "home at {home}");
        }
    }

    #[test]
    fn valid_scales_include_standard_fractional_and_exact_divisors() {
        let qhd = valid_scales(2560, 1440);
        assert!(qhd.iter().any(|&s| (s - 1.5).abs() < 1e-6), "2560x1440 must include 1.5x");
        assert_eq!(scale_label_for(1.5, 2560, 1440), "1.5× (1707×960)");

        let hd = valid_scales(1366, 768);
        assert!(hd.iter().any(|&s| (s - 1.25).abs() < 1e-6), "1366x768 must include 1.25x");
        assert!(hd.iter().any(|&s| (s - 1.5).abs() < 1e-6), "1366x768 must include 1.5x");

        let fhd = valid_scales(1920, 1080);
        assert!(fhd.iter().any(|&s| (s - 4.0 / 3.0).abs() < 1e-6));
        assert!(fhd.iter().any(|&s| (s - 1.75).abs() < 1e-6));
        assert!(fhd.iter().any(|&s| (s - 1.875).abs() < 1e-6));
        let idx_4_3 = nearest_scale(&fhd, 1.333333);
        assert!((fhd[idx_4_3] - 4.0 / 3.0).abs() < 1e-6);

        // 1920x1200 includes exact 1.07× (128/120 -> 1800x1125)
        let wuxga = valid_scales(1920, 1200);
        assert!(wuxga.iter().any(|&s| (s - 128.0 / 120.0).abs() < 1e-6));
        assert_eq!(scale_label_for(128.0 / 120.0, 1920, 1200), "1.07× (1800×1125)");
    }

    /// In the new look what is written of screens one over the other is at
    /// their side, and there is room for it; today's stay in the middle.
    #[test]
    fn the_dock_tabs_screens_leave_room_for_their_names() {
        let look = Look::new(true, Color::WHITE);
        let size = Size::new(620.0, TOPOLOGY_CANVAS_H);
        let on = |monitors: Vec<hypr::Monitor>, new: Option<Stage>| DockTopologyCanvas {
            monitors,
            dock_cfg: DockConfig::default(),
            active_outputs: Vec::new(),
            hover_pct: None,
            dark: true,
            accent: look.accent,
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            card_bg: look.card_bg,
            card_edge: look.card_edge,
            content_bg: look.content_bg,
            new,
        };
        let stage = || Some(Stage::of(&look, None, art::Pass::Over));
        let over = || vec![hypr_mon("A", 0, 0, 2560, 1440, 1.0), hypr_mon("B", 380, 1440, 2880, 1800, 1.6)];
        let aside = || vec![hypr_mon("A", 0, 0, 2560, 1440, 1.0), hypr_mon("B", 2560, 0, 2880, 1800, 1.6)];
        let right = |c: &DockTopologyCanvas| c.monitor_rects(size).iter().map(|(_, r)| r.x + r.width).fold(0.0, f32::max);
        for one in [over(), vec![hypr_mon("A", 0, 0, 2560, 1440, 1.0)]] {
            let c = on(one, stage());
            assert!(c.beside());
            assert!(right(&c) + BESIDE_GAP + BESIDE <= size.width, "{}", right(&c));
        }
        assert!(!on(aside(), stage()).beside());
        assert!(!on(over(), None).beside());
    }

    /// No arrangement of screens takes the page down, in either look: one
    /// under the other, side by side, tiny, over each other, or a single one.
    #[test]
    fn any_arrangement_of_screens_is_drawn() {
        use cosmic::iced::core::renderer::Headless;
        let _letters = crate::harness::letters();
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
        let theme = cosmic::Theme::dark();
        let look = Look::new(true, Color::WHITE);

        // The same numbers in every run.
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut upto = move |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as i32
        };
        let (mut edges, mut narrow) = (0, 0);
        for round in 0..600 {
            let kind = round % 5;
            let count = if kind == 4 { 1 } else { 2 + upto(5) };
            let mut monitors: Vec<hypr::Monitor> = Vec::new();
            for i in 0..count {
                let (w, h) = if kind == 2 || upto(4) == 0 { (1 + upto(200), 1 + upto(200)) } else { (640 + upto(7000), 360 + upto(7000)) };
                let scale = [0.0, 0.5, 1.0, 16.0 / 15.0, 1.5, 3.0][upto(6) as usize];
                let (x, y) = monitors.last().map_or((0, 0), |last| {
                    let (lw, lh) = last.logical_size();
                    match kind {
                        1 => (last.x + lw as i32, upto(400) - 200),
                        3 => (upto(3000) - 1500, upto(3000) - 1500),
                        _ => (last.x + upto(41) - 20, last.y + lh as i32),
                    }
                });
                monitors.push(hypr_mon(&format!("DP-{i}"), x, y, w, h, scale));
            }
            for preset in [EdgePreset::NonOverlap, EdgePreset::CenterDock] {
                let _ = preset.bounds(&monitors);
            }
            let bounds = Rectangle::new(Point::new(20.0, 30.0), Size::new([0.0, 40.0, 300.0, 620.0, 1400.0][upto(5) as usize], TOPOLOGY_CANVAS_H));
            let stages = [None, Some(Stage::of(&look, None, art::Pass::Under)), Some(Stage::of(&look, None, art::Pass::Over))];
            for new in stages {
                let c = DockTopologyCanvas {
                    active_outputs: monitors.iter().map(|m| m.name.clone()).collect(),
                    monitors: monitors.clone(),
                    dock_cfg: DockConfig {
                        split_edge: true,
                        auto_sidebar_below: false,
                        primary_position: DockPosition::Bottom,
                        edge_handle_a: upto(101) as f32,
                        edge_handle_b: upto(101) as f32,
                        edge_dock_inside: upto(2) == 0,
                        ..Default::default()
                    },
                    hover_pct: (upto(2) == 0).then(|| upto(101) as f32),
                    dark: true,
                    accent: look.accent,
                    fg: look.fg,
                    fg_subtle: look.fg_subtle,
                    card_bg: look.card_bg,
                    card_edge: look.card_edge,
                    content_bg: look.content_bg,
                    new,
                };
                let mut at = Point::new(bounds.x + upto(1400) as f32, bounds.y + upto(280) as f32);
                if let Some(seam) = c.active_seam(bounds.size()) {
                    edges += 1;
                    narrow += usize::from(seam.width < 14.0);
                    // On a handle: it is taken and moved.
                    at = Point::new(bounds.x + c.handle_positions(&seam).0, bounds.y + seam.y);
                }
                let mut state = Topology::default();
                let pointer = mouse::Cursor::Available(at);
                for event in [
                    mouse::Event::ButtonPressed(mouse::Button::Left),
                    mouse::Event::CursorMoved { position: at },
                    mouse::Event::ButtonReleased(mouse::Button::Left),
                ] {
                    let _ = canvas::Program::update(&c, &mut state, &Event::Mouse(event), bounds, pointer);
                    let _ = canvas::Program::mouse_interaction(&c, &state, bounds, pointer);
                    let _ = canvas::Program::draw(&c, &state, &renderer, &theme, bounds, pointer);
                }
            }

            // The arrangement's table, as paths and as the image it is at rest.
            let rects = DockTopologyCanvas {
                monitors: monitors.clone(),
                dock_cfg: DockConfig::default(),
                active_outputs: Vec::new(),
                hover_pct: None,
                dark: true,
                accent: look.accent,
                fg: look.fg,
                fg_subtle: look.fg_subtle,
                card_bg: look.card_bg,
                card_edge: look.card_edge,
                content_bg: look.content_bg,
                new: None,
            }
            .monitor_rects(bounds.size())
            .into_iter()
            .map(|(_, r)| r)
            .collect::<Vec<_>>();
            let table = Table {
                screens: rects
                    .into_iter()
                    .enumerate()
                    .map(|(i, rect)| TableScreen {
                        rect,
                        label: "Built-in Display".into(),
                        sub: "1920 × 1200 · 1.5×".into(),
                        num: i + 1,
                        main: i == 0,
                        state: [art::ScreenState::On, art::ScreenState::Mirror, art::ScreenState::Off][upto(3) as usize],
                        selected: upto(2) == 0,
                    })
                    .collect(),
                pal: art::Palette::of(&look),
                wall: None,
                held_bar: None,
                moving: false,
                pass: art::Pass::Over,
            };
            let _ = canvas::Program::draw(&table, &Default::default(), &renderer, &theme, bounds, mouse::Cursor::Unavailable);
            // A few: each is every pixel of it.
            if round % 10 < 5 && round < 100 {
                let raster = art::Raster::<Table>::default();
                let _ = raster.draw(&renderer, bounds.size(), table.clone(), |frame, pass| table.paint(frame, bounds.size(), pass));
            }
        }
        // It went where an edge is thinner than its handles, and where it is not.
        assert!(narrow > 50 && edges - narrow > 50, "{narrow} thin edges of {edges}");
    }

    #[test]
    fn non_overlapping_corners_preset_computes_exact_overlap() {
        // HDMI-A-1: 3840x2160 @ 1.6 = 2400x1350 at (0, 0)
        // DP-2:     1920x1200 @ 1.06667 = 1800x1125 at (266, 1350)
        let mons = vec![
            hypr_mon("HDMI-A-1", 0, 0, 3840, 2160, 1.6),
            hypr_mon("DP-2", 266, 1350, 1920, 1200, 1920.0 / 1800.0),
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
