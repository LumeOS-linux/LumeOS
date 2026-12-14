//! Displays (DisplaysPage.qml, with the confirm flow of Monitors.qml):
//! arrangement, per-monitor settings and Night Light.
//!
//! Edits go to a pending copy of the layout; Apply sends it to Hyprland in
//! one eval. A change that can leave a screen dark (on/off, mirror, mode,
//! scale, rotation) applies at once but reaches monitors.lua only on Keep,
//! and reverts by itself after 15 s; a position-only change is applied and
//! persisted straight away. The countdown runs as tasks, so it goes on with
//! the page off screen, and closing the window mid-countdown reverts before
//! the process ends (`before_exit`).

use std::cell::Cell;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{mouse_area, pin, responsive, stack};
use cosmic::iced::{Alignment, Border, Color, Length, Point, Subscription, Task, event, mouse};
use cosmic::widget;

use super::Ctx;
use crate::look::Look;
use crate::widgets::{self, RADIUS_CTL, RADIUS_GROUP, card, label, plain, switch, text};
use lume_settings_core::shell_ipc;
use lume_settings_core::store::Store;
use lume_shell_core::bluelight;
use lume_shell_core::monitors::{self, Monitor, Spec};

const CONFIRM_SECONDS: u32 = 15;
const CANVAS_H: f32 = 220.0;
const CANVAS_PAD: f32 = 28.0;
const SCALES: [f64; 9] = [1.0, 1.25, 1.3333333, 1.5, 1.6, 1.75, 2.0, 2.5, 3.0];
const TRANSFORMS: [&str; 4] = ["Normal", "90°", "180°", "270°"];
/// Config.barScreens: where the top bar goes when no main display is lit.
const BAR_SCREENS: [&str; 2] = ["HDMI-A-1", "eDP-1"];
const PRIMARY_KEY: &str = "primary_display";

/// A box being dragged: where it is (logical px) and where it was grabbed
/// (canvas px from its corner).
struct Drag {
    idx: usize,
    grab: (f32, f32),
    lx: f64,
    ly: f64,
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
    /// Hyprland's state, as last read.
    current: Vec<Monitor>,
    /// What the page shows and edits.
    pending: Vec<Monitor>,
    selected: usize,
    /// The next read replaces `pending` even if Hyprland did not change.
    force_reload: bool,
    canvas_w: Cell<f32>,
    cursor: Point,
    drag: Option<Drag>,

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
    scale_labels: Vec<String>,
    transform_labels: Vec<String>,

    night: bool,
    intensity: f32,
    intensity_gen: u64,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Vec<Monitor>),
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
    Keep,
    Revert,
    Countdown(u64),
    Applied,
    NightLight(bool),
    Intensity(f32),
    WriteIntensity(u64),
}

fn read() -> Task<Msg> {
    Task::future(monitors::read()).map(Msg::Read)
}

fn later(ms: u64, msg: Msg) -> Task<Msg> {
    Task::future(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        msg
    })
}

/// Applies (and persists, if asked) off the UI thread. The lid override,
/// when there is one, was written before this is called, so the shell's
/// lid policy never sees the change without it.
fn run_apply(specs: Vec<Spec>, persist: bool) -> Task<Msg> {
    Task::future(async move {
        if let Err(e) = monitors::apply(specs, persist).await {
            log::warn!("displays: {e}");
        }
        Msg::Applied
    })
}

fn bluelight_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/lumeos/bluelight.json")
}

fn display_name(m: &Monitor) -> &str {
    [&m.label, &m.description, &m.name].into_iter().find(|s| !s.is_empty()).map(|s| s.as_str()).unwrap_or("")
}

/// "1×", "1.25×", "1.33×" (as `Math.round(s * 100) / 100 + "×"`).
fn scale_label(s: f64) -> String {
    format!("{}×", (s * 100.0).round() / 100.0)
}

fn nearest_scale(v: f64) -> usize {
    let mut best = 0;
    for (i, s) in SCALES.iter().enumerate() {
        if (s - v).abs() < (SCALES[best] - v).abs() {
            best = i;
        }
    }
    best
}

fn alpha(c: Color, a: f32) -> Color {
    Color { a: c.a * a, ..c }
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let mut p = Page {
            current: Vec::new(),
            pending: Vec::new(),
            selected: 0,
            force_reload: true,
            canvas_w: Cell::new(600.0),
            cursor: Point::ORIGIN,
            drag: None,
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
            scale_labels: SCALES.iter().map(|s| scale_label(*s)).collect(),
            transform_labels: TRANSFORMS.iter().map(|s| s.to_string()).collect(),
            night: false,
            intensity: 0.6,
            intensity_gen: 0,
        };
        p.read_bluelight();
        (p, read())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        self.read_bluelight();
        if self.confirming {
            return read();
        }
        self.force_reload = true;
        read()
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

    fn index_of(&self, name: &str) -> Option<usize> {
        self.pending.iter().position(|m| m.name == name)
    }

    fn label_of<'a>(&'a self, name: &'a str) -> &'a str {
        self.pending.iter().find(|m| m.name == name).map(display_name).unwrap_or(name)
    }

    /// The lit outputs mirroring `name`.
    fn mirrors_of(&self, name: &str) -> Vec<&Monitor> {
        self.pending.iter().filter(|m| !m.disabled && m.mirror.as_deref() == Some(name)).collect()
    }

    fn sel_is_last_active(&self) -> bool {
        self.sel().is_some_and(|m| !m.disabled) && self.pending.iter().filter(|m| !m.disabled).count() <= 1
    }

    /// The output carrying the bar (GlobalStates.barScreen): the main
    /// display while it is lit, else the first lit of Config.barScreens,
    /// else the first lit output. Lit = on and not mirroring (no wl_output
    /// otherwise), in Hyprland's current state.
    fn main_name(&self, ctx: &Ctx) -> String {
        let lit: Vec<&str> =
            self.current.iter().filter(|m| !m.disabled && m.mirror.is_none()).map(|m| m.name.as_str()).collect();
        let want = ctx.store.str(PRIMARY_KEY, "");
        if !want.is_empty() && lit.contains(&want) {
            return want.to_string();
        }
        BAR_SCREENS
            .iter()
            .find(|n| lit.contains(n))
            .map(|n| n.to_string())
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
        self.mirror_labels = vec!["Off (extend)".to_string()];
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
            self.mirror_labels.push(format!("{} ({})", display_name(m), m.name));
        }
        self.resolutions = monitors::resolutions(&sel.modes);
        self.rate_modes = monitors::modes_at(&sel.modes, &self.cur_res());
        self.rate_labels = self.rate_modes.iter().map(|m| monitors::rate_label(m)).collect();
    }

    /// Canvas geometry for a canvas `width` px wide.
    fn geom(&self, width: f32) -> Geom {
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for m in &self.pending {
            let (w, h) = monitors::box_size(&self.pending, m);
            min_x = min_x.min(m.x as f64);
            min_y = min_y.min(m.y as f64);
            max_x = max_x.max((m.x + w) as f64);
            max_y = max_y.max((m.y + h) as f64);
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
        self.sync_options();
    }

    fn revert(&mut self) -> Task<Msg> {
        if !self.confirming {
            return Task::none();
        }
        self.confirming = false;
        self.confirm_gen += 1;
        self.keep_specs.clear();
        run_apply(std::mem::take(&mut self.revert_specs), false)
    }

    fn tick(&self) -> Task<Msg> {
        later(1000, Msg::Countdown(self.confirm_gen))
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(list) => {
                let changed = list != self.current;
                self.current = list;
                if self.drag.is_none() && (changed || self.force_reload) {
                    self.force_reload = false;
                    self.reload();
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
                    let bx = (g.ox + (m.x as f64 - g.min_x) * g.fit) as f32;
                    let by = (g.oy + (m.y as f64 - g.min_y) * g.fit) as f32;
                    self.drag =
                        Some(Drag { idx: i, grab: (self.cursor.x - bx, self.cursor.y - by), lx: m.x as f64, ly: m.y as f64 });
                    self.selected = i;
                    self.sync_options();
                }
            }
            Msg::Move(p) => {
                self.cursor = p;
                if self.drag.is_some() {
                    let g = self.geom(self.canvas_w.get());
                    if let Some(d) = self.drag.as_mut() {
                        d.lx = (p.x - d.grab.0) as f64 / g.fit - g.ox / g.fit + g.min_x;
                        d.ly = (p.y - d.grab.1) as f64 / g.fit - g.oy / g.fit + g.min_y;
                    }
                }
            }
            Msg::Release => {
                if let Some(d) = self.drag.take() {
                    let (x, y) = monitors::snap(&self.pending, d.idx, d.lx.round() as i32, d.ly.round() as i32);
                    if let Some(m) = self.pending.get_mut(d.idx) {
                        m.x = x;
                        m.y = y;
                    }
                }
            }
            Msg::Enabled(on) => {
                if !on && self.sel_is_last_active() {
                    return Task::none();
                }
                if let Some(name) = self.sel().map(|m| m.name.clone()) {
                    monitors::set_enabled(&mut self.pending, &name, on);
                    self.sync_options();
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
                    monitors::set_mirror_source(&mut self.pending, &name, src.as_deref());
                    self.sync_options();
                }
            }
            Msg::Resolution(i) => {
                let Some(res) = self.resolutions.get(i).cloned() else { return Task::none() };
                let modes = self.sel().map(|m| monitors::modes_at(&m.modes, &res)).unwrap_or_default();
                if let Some(mode) = modes.first().cloned() {
                    self.patch(|m| *m = monitors::with_mode(m, &mode));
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
                if let (Some(t), Some(s)) = (target, SCALES.get(i)) {
                    self.pending[t].scale = *s;
                    self.sync_options();
                }
            }
            Msg::Orientation(i) => self.patch(|m| m.transform = i.min(3) as u8),
            Msg::Apply => {
                if !self.dirty() {
                    return Task::none();
                }
                self.pending = monitors::normalized(&self.pending);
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
                    return Task::none();
                }
                self.confirming = false;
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
        }
        Task::none()
    }

    // ---- view ---------------------------------------------------------------

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        if self.confirming {
            return self.confirm_view(look);
        }
        let mut blocks: Vec<Element<'a, Msg>> = vec![self.arrangement(ctx)];
        if self.dirty() {
            blocks.push(self.apply_bar(look));
        }
        if let Some(sel) = self.sel() {
            blocks.push(self.monitor_header(sel, look));
            blocks.push(self.monitor_card(sel, ctx));
        }
        blocks.push(self.night_light(look));
        widgets::page_spaced(blocks, 16.0)
    }

    fn arrangement<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let main = self.main_name(ctx);
        let canvas = responsive(move |size| self.boxes(size.width, &main, look));
        let area = mouse_area(canvas).on_move(Msg::Move);
        plain(area, look.card_bg, Border { radius: RADIUS_GROUP.into(), width: 1.0, color: look.card_edge })
            .width(Length::Fill)
            .height(CANVAS_H)
            .clip(true)
            .into()
    }

    fn boxes<'a>(&'a self, width: f32, main: &str, look: &'a Look) -> Element<'a, Msg> {
        self.canvas_w.set(width);
        if self.pending.is_empty() {
            return widget::container(label("No monitors detected", 13.0, look.fg_subtle)).center(Length::Fill).into();
        }
        let g = self.geom(width);
        let p = &look.palette;
        let mut layers = stack![];
        for (i, m) in self.pending.iter().enumerate() {
            let (lx, ly) = match &self.drag {
                Some(d) if d.idx == i => (d.lx, d.ly),
                _ => (m.x as f64, m.y as f64),
            };
            let (bw, bh) = monitors::box_size(&self.pending, m);
            let (w, h) = ((bw as f64 * g.fit) as f32, (bh as f64 * g.fit) as f32);
            let x = (g.ox + (lx - g.min_x) * g.fit) as f32;
            let y = (g.oy + (ly - g.min_y) * g.fit) as f32;
            let sel = i == self.selected;
            let mirror = !m.disabled && m.mirror.is_some();
            let ghost = m.disabled || mirror;
            let opacity = if m.disabled { 0.55 } else if mirror && !sel { 0.8 } else { 1.0 };
            let bg = if ghost { Color::TRANSPARENT } else if sel { look.accent } else { p.card.track };
            let edge = if mirror { look.accent } else if look.dark { look.fg_subtle } else { Color::from_rgba(0.0, 0.0, 0.0, 0.35) };
            let edge_w = if mirror || m.disabled { if sel { 2.0 } else { 1.0 } } else { 0.0 };
            let (name_c, sub_c) = if ghost {
                let c = if mirror { look.accent } else { look.fg_subtle };
                (c, c)
            } else if sel {
                (Color::WHITE, Color::WHITE)
            } else {
                (look.fg, look.fg_subtle)
            };
            let sub = if m.disabled {
                "Off".to_string()
            } else if let Some(src) = &m.mirror {
                format!("Mirrors {src}")
            } else {
                format!("{}×{}", m.width, m.height)
            };
            let mut texts = widget::column::with_capacity(3)
                .spacing(1)
                .align_x(Alignment::Center)
                .push(text::<Msg>(m.name.clone(), 12.0, alpha(name_c, opacity), Weight::Semibold).wrapping(Wrapping::None))
                .push(text::<Msg>(sub, 9.0, alpha(sub_c, opacity), Weight::Normal).wrapping(Wrapping::None));
            let on = self.mirrors_of(&m.name);
            if !ghost && !on.is_empty() {
                let names: Vec<&str> = on.iter().map(|x| x.name.as_str()).collect();
                let c = if sel { Color::WHITE } else { look.accent };
                texts = texts.push(
                    text::<Msg>(format!("Also on {}", names.join(", ")), 9.0, alpha(c, opacity), Weight::Normal)
                        .wrapping(Wrapping::None),
                );
            }
            let mut inner = stack![widget::container(texts).center(Length::Fill)];
            if !ghost && m.name == main {
                let bar_h = (h * 0.07).clamp(3.0, 6.0);
                let c = if sel { Color { a: 0.9, ..Color::WHITE } } else { alpha(look.fg, 0.55) };
                inner = inner.push(
                    pin(plain(widget::Space::new(), c, Border { radius: (bar_h / 2.0).into(), ..Default::default() })
                        .width((w - 6.0).max(0.0))
                        .height(bar_h))
                    .x(3.0)
                    .y(3.0),
                );
            }
            let boxed = plain(inner, alpha(bg, opacity), Border { radius: RADIUS_CTL.into(), width: edge_w, color: alpha(edge, opacity) })
                .width(w)
                .height(h)
                .clip(true);
            let hit = mouse_area(boxed).on_press(Msg::Press(i)).interaction(mouse::Interaction::Pointer);
            layers = layers.push(pin(hit).x(x).y(y));
        }
        layers.width(Length::Fill).height(Length::Fill).into()
    }

    fn apply_bar<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        widget::row::with_children(vec![
            widget::Space::new().width(Length::Fill).into(),
            widgets::small_button("Revert", Some(Msg::Discard), look),
            widgets::accent_button("Apply", Some(Msg::Apply), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
    }

    fn confirm_view<'a>(&'a self, look: &'a Look) -> Element<'a, Msg> {
        let body = widget::column::with_children(vec![
            text::<Msg>("Keep these display settings?", 15.0, look.fg, Weight::Semibold).into(),
            label(format!("Reverting in {} s", self.confirm_left), 12.0, look.fg_subtle),
            widget::row::with_children(vec![
                widgets::small_button("Revert", Some(Msg::Revert), look),
                widgets::accent_button("Keep", Some(Msg::Keep), look),
            ])
            .spacing(8)
            .padding([8, 0, 0, 0])
            .into(),
        ])
        .spacing(6);
        let dialog = plain(body, look.card_bg, Border { radius: 18.0.into(), width: 1.0, color: look.card_edge })
            .padding(18)
            .width(360);
        widget::container(dialog).center_x(Length::Fill).padding([40, 0]).into()
    }

    fn monitor_header<'a>(&'a self, sel: &'a Monitor, look: &'a Look) -> Element<'a, Msg> {
        let status = if sel.disabled {
            "Off".to_string()
        } else if let Some(src) = &sel.mirror {
            format!("Mirroring {}", self.label_of(src))
        } else {
            let on = self.mirrors_of(&sel.name);
            if on.is_empty() {
                "Active".to_string()
            } else {
                format!("Active · shown on {}", on.iter().map(|x| display_name(x)).collect::<Vec<_>>().join(", "))
            }
        };
        let status_c = if !sel.disabled && sel.mirror.is_some() { look.accent } else { look.fg_subtle };
        widget::row::with_children(vec![
            widget::container(
                text::<Msg>(format!("{}  ·  {}", display_name(sel), sel.name), 13.0, look.fg, Weight::Semibold)
                    .wrapping(Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true)
            .into(),
            label(status, 12.0, status_c),
        ])
        .spacing(8)
        .padding([4, 4, 0, 4])
        .align_y(Alignment::Center)
        .into()
    }

    /// A row whose subtitle may take another color (the danger note).
    fn row_c<'a>(
        title: &'a str,
        sub: Option<(String, Color)>,
        suffix: Element<'a, Msg>,
        look: &Look,
    ) -> Element<'a, Msg> {
        let mut left = widget::column::with_capacity(2).spacing(1).push(text::<Msg>(title, 13.0, look.fg, Weight::Normal));
        if let Some((s, c)) = sub {
            left = left.push(text::<Msg>(s, 11.0, c, Weight::Normal)).padding([4, 0]);
        }
        widget::row::with_children(vec![widget::container(left).width(Length::Fill).into(), suffix])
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
        let enabled_sub = if last {
            ("Can't turn off the last active display".to_string(), look.palette.danger)
        } else if sel.disabled {
            ("Display is off — windows moved elsewhere".to_string(), look.fg_subtle)
        } else {
            ("Turn off to stop using this display".to_string(), look.fg_subtle)
        };
        let sw = lume_ui::shell::switch::switch(!sel.disabled, Msg::Enabled, look.palette);
        let sw: Element<'a, Msg> = if last { sw.disabled().into() } else { sw.into() };
        let mut rows = vec![Self::row_c("Enabled", Some(enabled_sub), sw, look)];
        if sel.disabled {
            return card(rows, look);
        }

        // Main display.
        let main = self.main_name(ctx);
        let is_main = sel.name == main;
        let can = sel.mirror.is_none();
        let main_sub = if !can {
            "A mirrored display can't hold the top bar"
        } else if is_main {
            if ctx.store.str(PRIMARY_KEY, "").is_empty() { "The top bar is here (automatic)" } else { "The top bar is here" }
        } else {
            "Move the top bar to this display"
        };
        let msw = lume_ui::shell::switch::switch(is_main, Msg::Main, look.palette);
        let msw: Element<'a, Msg> = if can { msw.into() } else { msw.disabled().into() };
        rows.push(Self::row_c("Main display", Some((main_sub.to_string(), look.fg_subtle)), msw, look));

        // Mirror.
        let mirror_sub = if let Some(src) = &sel.mirror {
            format!("Shows {}, scaled to fit this screen", self.label_of(src))
        } else {
            let on = self.mirrors_of(&sel.name);
            if on.is_empty() {
                "Show another display's content on this one".to_string()
            } else {
                format!("Source for {}", on.iter().map(|x| display_name(x)).collect::<Vec<_>>().join(", "))
            }
        };
        let mirror_idx =
            sel.mirror.as_ref().and_then(|src| self.mirror_names.iter().position(|n| n == src)).map(|j| j + 1).unwrap_or(0);
        rows.push(Self::row_c(
            "Mirror",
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
        rows.push(Self::row_c("Resolution", None, Self::select(&self.resolutions, res_idx, Msg::Resolution, look), look));
        let best = self.rate_modes.iter().filter_map(|m| monitors::parse_mode(m)).map(|p| p.refresh).fold(0.0, f64::max);
        let cur = monitors::parse_mode(&sel.mode).map(|p| p.refresh).unwrap_or(0.0);
        let rate_note = (best - cur > 1.0)
            .then(|| (format!("{} Hz is available at this resolution", best.round()), look.palette.danger));
        let cur_label = monitors::rate_label(&sel.mode);
        let rate_idx = self.rate_labels.iter().position(|l| *l == cur_label);
        rows.push(Self::row_c("Refresh rate", rate_note, Self::select(&self.rate_labels, rate_idx, Msg::Rate, look), look));

        // Scale (a mirror's is its source's).
        let scale_of = match &sel.mirror {
            Some(src) => self.index_of(src).map(|t| self.pending[t].scale),
            None => Some(sel.scale),
        };
        let scale_sub = sel.mirror.as_ref().map(|src| {
            (format!("Shared with {} — sizes everything on both screens", self.label_of(src)), look.fg_subtle)
        });
        rows.push(Self::row_c(
            "Scale",
            scale_sub,
            Self::select(&self.scale_labels, Some(scale_of.map(nearest_scale).unwrap_or(0)), Msg::Scale, look),
            look,
        ));

        if sel.mirror.is_none() {
            rows.push(Self::row_c(
                "Orientation",
                None,
                Self::select(&self.transform_labels, Some(sel.transform.min(3) as usize), Msg::Orientation, look),
                look,
            ));
        }

        let pos_title = if sel.mirror.is_some() { "Position when extended" } else { "Position" };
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
            "Night Light",
            Some(("Reduce blue light for warmer colors".to_string(), look.fg_subtle)),
            switch(self.night, Msg::NightLight, look),
            look,
        )];
        if self.night {
            let temp = widgets::slider_row(
                "Temperature",
                None,
                format!("{} K", self.temp()),
                widgets::slider(0.0..=1.0, self.intensity, 0.01, Msg::Intensity, None, look),
                0.0,
                look,
            );
            rows.push(widgets::fill(look.row_divider, Length::Fill, 1));
            rows.push(temp);
        }
        // The page's 16 spacing and the title's -8 margin: 8 px.
        widgets::group_gap("NIGHT LIGHT", widgets::card_pad(widget::column::with_children(rows).spacing(12), 14.0, look), 8.0, look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        let release = event::listen_with(|e, _, _| match e {
            cosmic::iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Msg::Release),
            _ => None,
        });
        if self.confirming || self.drag.is_some() {
            return release;
        }
        // Hyprland emits no event for a mode, scale or mirror change made
        // elsewhere: re-read (over the socket, no process) every 2 s.
        Subscription::batch([release, cosmic::iced::time::every(Duration::from_secs(2)).map(|_| Msg::Refresh)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_labels_match_qml() {
        let l: Vec<String> = SCALES.iter().map(|s| scale_label(*s)).collect();
        assert_eq!(l, ["1×", "1.25×", "1.33×", "1.5×", "1.6×", "1.75×", "2×", "2.5×", "3×"]);
        assert_eq!(nearest_scale(1.333333), 2);
        assert_eq!(nearest_scale(1.2), 1);
    }
}
