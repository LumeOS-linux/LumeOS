//! Windows & Focus (Focus & Hover + Decorations & Glass):
//!
//! - **Focus & Hover**: interactive 2-window Hover Focus Sandbox, hover focus
//!   switches/delay, window placement & cursor options backed by
//!   `lume_settings_core::hypr_studio::FocusConfig` (persisted to `settings.json`,
//!   written to `gui_overrides.lua`, and applied live via `hypr::request`).
//! - **Decorations & Glass**: gaps, corner radius, shadow, opacity, per-app
//!   opacity exceptions, border size and colours (with HSV color picker modal),
//!   and Restore defaults.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::alignment::Vertical;
use cosmic::iced::border::Radius;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::{
    self, Action, Canvas, Fill, Frame, Geometry, Gradient, LineCap, Path, Stroke,
    gradient::Linear as CanvasLinear,
    path::Arc,
};
use cosmic::iced::widget::text::Alignment as TextAlign;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Pixels, Point, Radians, Rectangle, Size,
    Subscription, Task, mouse,
};
use cosmic::widget;
use serde_json::{Map, Value, json};

use super::Ctx;
use crate::color_picker::{PickerMsg, PickerState};
use crate::look::{Look, mix};
use crate::mini;
use crate::widgets::{
    self, card, card_flush, card_raw, group, label, page, row, small_button, stepper, switch_row,
    text,
};
use lume_settings_core::decorations::{self as deco, Current, Exception};
use lume_settings_core::hypr_studio::{self, FocusConfig, MotionConfig, ShortcutOverrides};
use lume_shell_core::hypr;
use lume_shell_core::monitors::lume_wm;

const ROWS: [(&str, &[&str]); 2] = [
    ("Focused window", &["active1", "active2"]),
    ("Unfocused window", &["inactive"]),
];
/// Temporarily locks window opacity at 100% while blur & transparency are being reworked.
const OPACITY_LOCKED: bool = true;
const SANDBOX_H: f32 = 184.0;
const WINDOW_MODES: [&str; 2] = ["Floating (Desktop style)", "Tiled (Auto-split)"];

/// A control the compositor does nothing with: it is stored, and nobody reads it there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unread {
    /// Everything of the tab Focus & Hover (`hypr_focus`).
    Focus,
    NumLock,
    WorkspaceMotion,
    PopupMotion,
    GenieMesh,
    /// Asked of the compositor, and not in [`UNREAD`]: [`night_light`].
    NightLight,
}

/// Whether the compositor changes the screens' colours, once it said so.
static NIGHT_LIGHT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Asks the compositor whether Night Light does anything there. Until it
/// answers the new look leaves it out.
pub(crate) async fn ask_night_light() {
    if let Ok(can) = tokio::task::spawn_blocking(lume_shell_core::bluelight::supported).await {
        let _ = NIGHT_LIGHT.set(can);
    }
}

fn night_light(new: bool, can: Option<bool>) -> bool {
    !new || can == Some(true)
}

/// The ones the new look leaves out on lume-comp. The day it reads one, that
/// one comes off this list and its control is back; what is stored is never
/// touched.
///
/// Two of `Focus` were not seen idle in a running lume-comp: "Default window
/// mode" and "Keep focus with popovers". They are here because lume-comp does
/// not read `hypr_focus` (checked in its ee531ac4 and in its main dc1e29cb),
/// and must come off this list if one day it does.
pub(crate) const UNREAD: &[Unread] =
    &[Unread::Focus, Unread::NumLock, Unread::WorkspaceMotion, Unread::PopupMotion, Unread::GenieMesh];

/// Whether a page shows `control`.
pub(crate) fn shown(control: Unread) -> bool {
    if control == Unread::NightLight {
        return night_light(widgets::nevoa(), NIGHT_LIGHT.get().copied());
    }
    shows(control, widgets::nevoa(), hypr::is_lume_comp())
}

fn shows(control: Unread, new: bool, lume_comp: bool) -> bool {
    !(new && lume_comp && UNREAD.contains(&control))
}

/// What a stepper in a row of two is of.
fn said_of<'a>(of: &'a str, look: &Look) -> Element<'a, Msg> {
    widgets::styled::<Msg>(of, lume_ui::text::Style::Subheadline, false, look.fg_subtle)
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Focus,
    Decorations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxWin {
    Files,
    Terminal,
}

#[derive(Debug, Clone, Copy)]
struct PendingFocus {
    target: SandboxWin,
    started: Instant,
    delay_ms: u32,
}

pub struct Page {
    tab: Tab,
    focus: FocusConfig,
    window_modes: Vec<String>,
    sandbox_focused: SandboxWin,
    sandbox_raised: SandboxWin,
    sandbox_hover: Option<SandboxWin>,
    sandbox_pending: Option<PendingFocus>,
    sandbox_now: Instant,

    current: Current,
    /// Changes not yet stored (the QML's `_staged`).
    staged: Map<String, Value>,
    /// The shell's Super+W mode was on when the page opened: applies keep
    /// the focused window opaque until the user moves its opacity here.
    opaque: bool,
    apply_gen: u64,
    persist_gen: u64,
    open_classes: Vec<String>,
    add_options: Vec<String>,
    pending_lua: Vec<String>,
    lua_gen: u64,
    border_gen: u64,
    /// Hex being typed per border row.
    border_edit: [Option<String>; 2],
    picker: Option<(usize, PickerState)>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    // Tabs & Focus
    Tab(Tab),
    SandboxHover(Option<SandboxWin>),
    SandboxClick(SandboxWin),
    SandboxFrame,
    FocusHover(bool),
    FocusHoverDelay(f32),
    FocusHoverRaise(bool),
    FocusIgnoreFastPass(bool),
    FocusKeepPopovers(bool),
    FocusDefaultMode(usize),
    FocusWarpOnOpen(bool),
    FocusClampTopbar(bool),

    // Decorations & Glass
    Read(Box<Current>, Vec<String>, bool),
    Options(Box<Current>),
    Set(&'static str, Value),
    Apply(u64),
    Persist(u64),
    ShadowEnabled(bool),
    ShadowIntensity(f32),
    SsdEnabled(bool),
    Exception(String, f32, f32),
    RemoveException(String),
    AddException(usize),
    FlushLua(u64),
    BorderEdit(usize, String),
    BorderSubmit(usize),
    BorderPick(usize),
    Picker(PickerMsg),
    ApplyBorders(u64),
    Reset,
    Done,
}

async fn read_options(merged: Map<String, Value>) -> Current {
    if hypr::is_lume_comp() {
        return Current::from_overrides(&merged);
    }
    let mut c = Current::default();
    for spec in &deco::SPECS {
        if let Ok(answer) = hypr::request(&format!("j/getoption {}", spec.path)).await {
            c.read_option(&answer, &merged);
        }
    }
    c
}

fn later(ms: u64, msg: Msg) -> Task<Msg> {
    Task::future(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        msg
    })
}

async fn send(req: String) {
    if hypr::is_lume_comp() {
        return;
    }
    match hypr::request(&req).await {
        Ok(r) if !r.trim().is_empty() && r.trim() != "ok" => log::warn!("hyprland `{req}`: {}", r.trim()),
        Err(e) => log::warn!("hyprland: {e}"),
        _ => {}
    }
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let mut page = Page {
            tab: Tab::Focus,
            focus: FocusConfig::load(&ctx.store),
            window_modes: WINDOW_MODES.iter().map(|s| (*s).to_string()).collect(),
            sandbox_focused: SandboxWin::Files,
            sandbox_raised: SandboxWin::Files,
            sandbox_hover: None,
            sandbox_pending: None,
            sandbox_now: Instant::now(),

            current: Current::default(),
            staged: Map::new(),
            opaque: false,
            apply_gen: 0,
            persist_gen: 0,
            open_classes: Vec::new(),
            add_options: Vec::new(),
            pending_lua: Vec::new(),
            lua_gen: 0,
            border_gen: 0,
            border_edit: [None, None],
            picker: None,
        };
        let task = page.shown(ctx);
        (page, task)
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.focus = FocusConfig::load(&ctx.store);
        self.sandbox_pending = None;
        self.sandbox_hover = None;
        self.border_edit = [None, None];
        self.picker = None;
        let merged = self.merged(ctx);
        Task::future(async move {
            let current = read_options(merged).await;
            let classes = if hypr::is_lume_comp() {
                let mut seen: Vec<String> = lume_wm::lume_comp::snapshot()
                    .await
                    .map(|wm| {
                        wm.windows
                            .into_iter()
                            .map(|w| w.app_id)
                            .filter(|c| !c.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                seen.sort_by_key(|s| s.to_lowercase());
                seen.dedup();
                seen
            } else {
                hypr::request("j/clients").await.map(|j| deco::open_classes(&j)).unwrap_or_default()
            };
            let opaque = if hypr::is_lume_comp() {
                false
            } else {
                tokio::task::spawn_blocking(deco::opaque_mode_active).await.unwrap_or(false)
            };
            Msg::Read(Box::new(current), classes, opaque)
        })
    }

    pub fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    pub fn picker_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        self.picker.as_ref().map(|(_, p)| p.view(look, Msg::Picker))
    }

    fn commit_focus(&self, ctx: &mut Ctx) -> Task<Msg> {
        self.focus.save(&mut ctx.store);
        if hypr::is_lume_comp() {
            return Task::none();
        }
        let motion = MotionConfig::load(&ctx.store);
        let shortcuts = ShortcutOverrides::load(&ctx.store);
        if let Err(e) = hypr_studio::write_gui_overrides(&motion, &self.focus, &shortcuts) {
            log::warn!("gui_overrides.lua: {e}");
        }
        let req = format!("eval {}", self.focus.lua_eval_snippet());
        Task::future(async move {
            send(req).await;
            Msg::Done
        })
    }

    fn commit_border(&mut self, i: usize, hex: &str, ctx: &mut Ctx) -> Task<Msg> {
        let mode = if ctx.look.dark { "dark" } else { "light" };
        let colors = deco::border_colors(ctx.store.get("border_colors"));
        ctx.set("border_colors", deco::with_border(&colors, mode, ROWS[i].1, hex));
        self.border_gen += 1;
        // One reload for a burst; also lets settings.json land first.
        later(200, Msg::ApplyBorders(self.border_gen))
    }

    fn overrides(ctx: &Ctx) -> Map<String, Value> {
        ctx.store.get("hypr_decorations").and_then(Value::as_object).cloned().unwrap_or_default()
    }

    /// Overrides + what is in flight.
    fn merged(&self, ctx: &Ctx) -> Map<String, Value> {
        let mut m = Self::overrides(ctx);
        for (k, v) in &self.staged {
            m.insert(k.clone(), v.clone());
        }
        m
    }

    fn exceptions(ctx: &Ctx) -> Vec<Exception> {
        deco::exceptions(ctx.store.get("opacity_exceptions"))
    }

    fn sync_add_options(&mut self, ctx: &Ctx) {
        let taken: Vec<String> = Self::exceptions(ctx).into_iter().map(|e| e.class).collect();
        let mut opts = vec!["Choose…".to_string()];
        opts.extend(self.open_classes.iter().filter(|c| !taken.contains(c)).cloned());
        self.add_options = opts;
    }

    fn queue_lua(&mut self, stmt: String) -> Task<Msg> {
        // Nobody there runs it.
        if hypr::is_lume_comp() {
            return Task::none();
        }
        self.pending_lua.push(stmt);
        self.lua_gen += 1;
        later(80, Msg::FlushLua(self.lua_gen))
    }

    fn set(&mut self, key: &'static str, value: Value) -> Task<Msg> {
        if OPACITY_LOCKED && matches!(key, "activeOpacity" | "inactiveOpacity") {
            return Task::none();
        }
        let v = deco::normalize(key, value);
        if key == "activeOpacity" {
            // Moving it here cancels Super+W (the shell sees the stored change).
            self.opaque = false;
        }
        self.current.set(key, &v);
        self.staged.insert(key.to_string(), v);
        self.apply_gen += 1;
        self.persist_gen += 1;
        Task::batch([later(50, Msg::Apply(self.apply_gen)), later(300, Msg::Persist(self.persist_gen))])
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Tab(tab) => {
                self.tab = tab;
                if tab != Tab::Focus {
                    self.sandbox_pending = None;
                    self.sandbox_hover = None;
                }
            }
            Msg::SandboxHover(target) => {
                self.sandbox_hover = target;
                if self.focus.hover_focus
                    && let Some(win) = target
                    && win != self.sandbox_focused
                {
                    if self.focus.hover_delay_ms == 0 {
                        self.sandbox_focused = win;
                        if self.focus.hover_raise {
                            self.sandbox_raised = win;
                        }
                        self.sandbox_pending = None;
                    } else {
                        let now = Instant::now();
                        self.sandbox_now = now;
                        self.sandbox_pending = Some(PendingFocus {
                            target: win,
                            started: now,
                            delay_ms: self.focus.hover_delay_ms,
                        });
                    }
                } else {
                    self.sandbox_pending = None;
                }
            }
            Msg::SandboxClick(win) => {
                self.sandbox_focused = win;
                self.sandbox_raised = win;
                self.sandbox_hover = Some(win);
                self.sandbox_pending = None;
            }
            Msg::SandboxFrame => {
                if let Some(pending) = self.sandbox_pending {
                    let now = Instant::now();
                    self.sandbox_now = now;
                    let elapsed = now.saturating_duration_since(pending.started);
                    if elapsed >= Duration::from_millis(u64::from(pending.delay_ms)) {
                        self.sandbox_focused = pending.target;
                        if self.focus.hover_raise {
                            self.sandbox_raised = pending.target;
                        }
                        self.sandbox_pending = None;
                    }
                }
            }
            Msg::FocusHover(on) => {
                self.focus.hover_focus = on;
                self.sandbox_pending = None;
                return self.commit_focus(ctx);
            }
            Msg::FocusHoverDelay(v) => {
                let ms = (((v / 20.0).round() as u32) * 20).clamp(0, 600);
                if ms != self.focus.hover_delay_ms {
                    self.focus.hover_delay_ms = ms;
                    self.sandbox_pending = None;
                    return self.commit_focus(ctx);
                }
            }
            Msg::FocusHoverRaise(on) => {
                self.focus.hover_raise = on;
                return self.commit_focus(ctx);
            }
            Msg::FocusIgnoreFastPass(on) => {
                self.focus.ignore_fast_pass = on;
                return self.commit_focus(ctx);
            }
            Msg::FocusKeepPopovers(on) => {
                self.focus.keep_focus_on_popovers = on;
                return self.commit_focus(ctx);
            }
            Msg::FocusDefaultMode(idx) => {
                let floating = idx == 0;
                if floating != self.focus.default_floating {
                    self.focus.default_floating = floating;
                    return self.commit_focus(ctx);
                }
            }
            Msg::FocusWarpOnOpen(on) => {
                self.focus.warp_on_open = on;
                return self.commit_focus(ctx);
            }
            Msg::FocusClampTopbar(on) => {
                self.focus.clamp_topbar_ceiling = on;
                return self.commit_focus(ctx);
            }

            Msg::Read(current, classes, opaque) => {
                self.current = *current;
                self.open_classes = classes;
                self.opaque = opaque;
                self.sync_add_options(ctx);
            }
            Msg::Options(current) => self.current = *current,
            Msg::Set(key, value) => return self.set(key, value),
            Msg::Apply(generation) => {
                if generation != self.apply_gen {
                    return Task::none();
                }
                let merged = self.merged(ctx);
                if hypr::is_lume_comp() {
                    let Some(action) = deco::set_decorations_action(&merged) else {
                        return Task::none();
                    };
                    return Task::future(async move {
                        if let Err(err) = lume_wm::lume_comp::send_action(action).await {
                            log::warn!("lume-comp set_decorations: {err}");
                        }
                        Msg::Options(Box::new(Current::from_overrides(&merged)))
                    });
                }
                let Some(req) = deco::eval_request(&merged, ctx.look.dark, self.opaque.then_some(1.0)) else {
                    return Task::none();
                };
                return Task::future(async move {
                    send(req).await;
                    // What the compositor holds now, keys without an override included.
                    Msg::Options(Box::new(read_options(merged).await))
                });
            }
            Msg::Persist(generation) => {
                if generation == self.persist_gen && !self.staged.is_empty() {
                    let merged = self.merged(ctx);
                    ctx.set("hypr_decorations", Value::Object(merged));
                    self.staged.clear();
                }
            }
            Msg::ShadowEnabled(on) => {
                let mut task = self.set("shadowEnabled", json!(on));
                // On at 0 % would show nothing: bring the intensity back too.
                if on && self.current.shadow_intensity() == 0 {
                    let color = deco::with_intensity(&self.current.shadow_color, 35);
                    task = Task::batch([task, self.set("shadowColor", json!(color))]);
                }
                return task;
            }
            Msg::ShadowIntensity(pct) => {
                let color = deco::with_intensity(&self.current.shadow_color, pct.round() as i64);
                return self.set("shadowColor", json!(color));
            }
            Msg::SsdEnabled(on) => {
                return self.set("ssdEnabled", json!(on));
            }
            Msg::Exception(class, active, inactive) => {
                let mut list = Self::exceptions(ctx);
                let stmt = deco::set_exception(&mut list, &class, active as f64 / 100.0, inactive as f64 / 100.0);
                ctx.set("opacity_exceptions", deco::exceptions_value(&list));
                self.sync_add_options(ctx);
                return self.queue_lua(stmt);
            }
            Msg::RemoveException(class) => {
                let mut list = Self::exceptions(ctx);
                let stmt = deco::remove_exception(&mut list, &class);
                ctx.set("opacity_exceptions", deco::exceptions_value(&list));
                self.sync_add_options(ctx);
                return self.queue_lua(stmt);
            }
            Msg::AddException(i) => {
                if i > 0
                    && let Some(class) = self.add_options.get(i).cloned()
                {
                    return self.update(Msg::Exception(class, 100.0, 100.0), ctx);
                }
            }
            Msg::FlushLua(generation) => {
                if generation == self.lua_gen && !self.pending_lua.is_empty() {
                    let req = format!("eval {}", self.pending_lua.join(" "));
                    self.pending_lua.clear();
                    return Task::future(async move {
                        send(req).await;
                        Msg::Done
                    });
                }
            }
            Msg::BorderEdit(i, s) => self.border_edit[i] = Some(s),
            Msg::BorderSubmit(i) => {
                let Some(hex) = self.border_edit[i].take().as_deref().and_then(deco::parse_hex) else {
                    return Task::none();
                };
                return self.commit_border(i, &hex, ctx);
            }
            Msg::BorderPick(i) => {
                let mode = if ctx.look.dark { "dark" } else { "light" };
                let colors = deco::border_colors(ctx.store.get("border_colors"));
                let stored = deco::border_hex(&colors, mode, ROWS[i].1[0]);
                let current = self.border_edit[i].as_deref().unwrap_or(&stored);
                self.picker = Some((i, PickerState::from_hex(ROWS[i].0, current, ctx.look.accent)));
            }
            Msg::Picker(pm) => {
                if let Some((idx, p)) = self.picker.as_mut() {
                    let row_idx = *idx;
                    if let Some(done) = p.update(pm) {
                        self.picker = None;
                        if let Some(hex) = done {
                            self.border_edit[row_idx] = None;
                            return self.commit_border(row_idx, &hex.to_lowercase(), ctx);
                        }
                    }
                }
            }
            Msg::ApplyBorders(generation) => {
                if generation == self.border_gen {
                    if hypr::is_lume_comp() {
                        return Task::none();
                    }
                    return Task::future(async {
                        let _ = tokio::task::spawn_blocking(|| {
                            // toggle-theme rewrites colors.lua for the current mode and reloads Hyprland.
                            let home = std::env::var("HOME").unwrap_or_default();
                            let _ = std::process::Command::new(format!("{home}/.local/bin/toggle-theme"))
                                .args(["borders", "-q"])
                                .stdin(std::process::Stdio::null())
                                .status();
                        })
                        .await;
                        Msg::Done
                    });
                }
            }
            Msg::Reset => {
                self.staged.clear();
                self.apply_gen += 1;
                self.persist_gen += 1;
                ctx.set("hypr_decorations", json!({}));
                if hypr::is_lume_comp() {
                    let def = Current::default();
                    self.current = def.clone();
                    return Task::future(async move {
                        let _ = lume_wm::lume_comp::send_action(lume_wm::WmAction::SetDecorations {
                            rounding: Some(def.rounding as u8),
                            border_size: Some(def.border_size as u8),
                            shadow: Some(def.shadow_enabled),
                            shadow_focused: Some(def.shadow_focused as u8),
                            shadow_unfocused: Some(def.shadow_unfocused as u8),
                            ssd_enabled: Some(def.ssd_enabled),
                        })
                        .await;
                        Msg::Options(Box::new(def))
                    });
                }
                // Only a reload truly gives a key back to decorations.lua.
                return Task::future(async {
                    send("reload config-only".into()).await;
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Msg::Options(Box::new(read_options(Map::new()).await))
                });
            }
            Msg::Done => {}
        }
        Task::none()
    }

    /// The tab there is to see: the look may change with the page open.
    fn tab(&self) -> Tab {
        if shown(Unread::Focus) { self.tab } else { Tab::Decorations }
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut items: Vec<Element<'a, Msg>> = Vec::new();
        // A tab alone needs no switcher.
        if shown(Unread::Focus) {
            items.push(self.tab_switcher(look));
        }
        match self.tab() {
            Tab::Focus => items.extend(self.focus_blocks(look)),
            Tab::Decorations => items.extend(self.decorations_blocks(ctx)),
        }
        items.push(widget::Space::new().height(8).into());
        page(items)
    }

    /// Clean Tahoe segmented tab bar at the top of the page.
    fn tab_switcher<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        widgets::segmented_control(
            &[
                (Tab::Focus, "Focus & Hover"),
                (Tab::Decorations, "Decorations & Glass"),
            ],
            self.tab,
            Msg::Tab,
            true,
            look,
        )
    }

    fn focus_blocks<'a>(&'a self, look: &Look) -> Vec<Element<'a, Msg>> {
        let progress = self.sandbox_pending.and_then(|pending| {
            if pending.delay_ms == 0 {
                return None;
            }
            let elapsed = self.sandbox_now.saturating_duration_since(pending.started).as_secs_f32() * 1000.0;
            Some((elapsed / pending.delay_ms as f32).clamp(0.0, 1.0))
        });

        let sandbox_canvas: Element<'a, Msg> = Canvas::new(SandboxCanvas {
            focused: self.sandbox_focused,
            raised: self.sandbox_raised,
            hovered: self.sandbox_hover,
            hover_focus: self.focus.hover_focus,
            hover_delay_ms: self.focus.hover_delay_ms,
            pending_target: self.sandbox_pending.map(|p| p.target),
            progress,
            dark: look.dark,
            accent: look.accent,
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            signs: [false, true].map(|focused| mini::signs(look, focused)),
            shadows: preview_shadows(&self.current, look.dark),
        })
        .width(Length::Fill)
        .height(Length::Fixed(SANDBOX_H))
        .into();

        let sandbox_card = card_flush(sandbox_canvas, look);

        let delay_value = format!("{} ms", self.focus.hover_delay_ms);
        let delay_row = if self.focus.hover_focus {
            widgets::slider_row(
                "Hover focus delay",
                Some("Wait time before switching focus to a hovered window".into()),
                delay_value,
                widgets::slider(
                    0.0..=600.0,
                    self.focus.hover_delay_ms as f32,
                    20.0,
                    Msg::FocusHoverDelay,
                    None,
                    look,
                ),
                0.0,
                look,
            )
        } else {
            widgets::slider_row_disabled(
                "Hover focus delay",
                Some("Wait time before switching focus to a hovered window".into()),
                delay_value,
                widgets::slider_disabled(0.0..=600.0, self.focus.hover_delay_ms as f32, look),
                0.0,
                look,
            )
        };

        let hover_card = card(
            vec![
                switch_row(
                    "Focus follows mouse (Hover Focus)",
                    Some("Automatically focus the window under your pointer".into()),
                    self.focus.hover_focus,
                    Msg::FocusHover,
                    look,
                ),
                delay_row,
                switch_row(
                    "Raise floating window on hover",
                    Some("Bring overlapped floating windows to the front".into()),
                    self.focus.hover_raise,
                    Msg::FocusHoverRaise,
                    look,
                ),
                switch_row(
                    "Ignore fast pass-through",
                    Some("Crossing a window quickly never steals focus".into()),
                    self.focus.ignore_fast_pass,
                    Msg::FocusIgnoreFastPass,
                    look,
                ),
                switch_row(
                    "Keep focus while app menus & popovers are open",
                    Some("Prevents overflowing context menus from focusing the window behind them".into()),
                    self.focus.keep_focus_on_popovers,
                    Msg::FocusKeepPopovers,
                    look,
                ),
            ],
            look,
        );

        let mode_select = crate::widgets::select(
            &self.window_modes,
            Some(if self.focus.default_floating { 0 } else { 1 }),
            Msg::FocusDefaultMode,
            look,
        );

        let placement_card = card(
            vec![
                row(
                    "Default window mode",
                    Some("How newly opened windows are positioned on screen".into()),
                    mode_select,
                    look,
                ),
                switch_row(
                    "Move cursor to newly opened windows",
                    Some("Center the pointer on newly opened windows".into()),
                    self.focus.warp_on_open,
                    Msg::FocusWarpOnOpen,
                    look,
                ),
                switch_row(
                    "Keep floating windows below top bar",
                    Some("Prevent floating windows from sliding underneath the top bar".into()),
                    self.focus.clamp_topbar_ceiling,
                    Msg::FocusClampTopbar,
                    look,
                ),
            ],
            look,
        );

        vec![
            widgets::group_flush("Hover Focus Sandbox", sandbox_card, look),
            group("Hover Focus", hover_card, look),
            group("Window Placement & Cursor", placement_card, look),
        ]
    }

    fn decorations_blocks<'a>(&'a self, ctx: &'a Ctx) -> Vec<Element<'a, Msg>> {
        let look = &ctx.look;
        let c = &self.current;
        let is_lume = hypr::is_lume_comp();
        let px = |key: &'static str, v: i64, max: f32| -> Element<'a, Msg> {
            stepper(v as f32, 0.0..=max, 1.0, move |x| Msg::Set(key, json!(x)), look).suffix(" px").view()
        };
        let pct = |key: &'static str, v: f64| -> Element<'a, Msg> {
            stepper((v * 100.0).round() as f32, 50.0..=100.0, 1.0, move |x| Msg::Set(key, json!((x / 100.0) as f64)), look)
                .suffix("%")
                .view()
        };

        let mut items: Vec<Element<'a, Msg>> = Vec::new();
        if !is_lume {
            items.push(widgets::group_flush(
                "Gaps",
                card(
                    vec![
                        row("Inner gap", None, px("gapsIn", c.gaps_in, 30.0), look),
                        row("Outer gap", None, px("gapsOut", c.gaps_out, 60.0), look),
                    ],
                    look,
                ),
                look,
            ));
        }

        let mut appearance_rows = vec![row("Corner radius", None, px("rounding", c.rounding, 40.0), look)];
        if is_lume {
            appearance_rows.push(switch_row(
                crate::widgets::said("Window titlebars (macOS SSD)", "Window titlebars"),
                Some(
                    crate::widgets::said(
                        "Draw native LumeOS titlebars with traffic-light controls on windows",
                        "Draw LumeOS titlebars, with their buttons, on every window",
                    )
                    .into(),
                ),
                c.ssd_enabled,
                Msg::SsdEnabled,
                look,
            ));
        }
        items.push(if is_lume {
            widgets::group_flush("Appearance", card(appearance_rows, look), look)
        } else {
            group("Appearance", card(appearance_rows, look), look)
        });

        let mut shadow_rows = vec![switch_row(
            "Window shadows",
            Some("Drop shadow behind windows for visual depth".into()),
            c.shadow_enabled,
            Msg::ShadowEnabled,
            look,
        )];
        if is_lume {
            for (title, key, value) in [
                ("Focused window", "shadowFocused", c.shadow_focused),
                ("Unfocused windows", "shadowUnfocused", c.shadow_unfocused),
            ] {
                shadow_rows.push(row(
                    title,
                    None,
                    stepper(value as f32, 0.0..=100.0, 5.0, move |x| Msg::Set(key, json!(x)), look)
                        .suffix("%")
                        .enabled(c.shadow_enabled)
                        .view(),
                    look,
                ));
            }
        } else {
            shadow_rows.push(row(
                "Intensity",
                None,
                stepper(c.shadow_intensity() as f32, 0.0..=100.0, 5.0, Msg::ShadowIntensity, look)
                    .suffix("%")
                    .enabled(c.shadow_enabled)
                    .view(),
                look,
            ));
        }
        items.push(group("Shadow", card(shadow_rows, look), look));

        if !is_lume {
            items.push(group(
                "Opacity",
                card(
                    if OPACITY_LOCKED {
                        let locked = |key: &'static str| -> Element<'a, Msg> {
                            stepper(100.0, 50.0..=100.0, 1.0, move |x| Msg::Set(key, json!((x / 100.0) as f64)), look)
                                .suffix("%")
                                .enabled(false)
                                .view()
                        };
                        let sub: Option<std::borrow::Cow<'a, str>> =
                            Some("Temporarily disabled while blur & transparency are being reworked".into());
                        vec![
                            row("Active window", sub.clone(), locked("activeOpacity"), look),
                            row("Inactive window", sub, locked("inactiveOpacity"), look),
                        ]
                    } else {
                        vec![
                            row("Active window", None, pct("activeOpacity", c.active_opacity), look),
                            row("Inactive window", None, pct("inactiveOpacity", c.inactive_opacity), look),
                        ]
                    },
                    look,
                ),
                look,
            ));
            items.push(group("Opacity Exceptions", self.exceptions_card(ctx), look));
        } else {
            items.push(group("Opacity", Self::sidebars_card(ctx), look));
        }

        let mode = if look.dark { "dark" } else { "light" };
        let colors = deco::border_colors(ctx.store.get("border_colors"));
        let mut border_rows = vec![row("Border size", None, px("borderSize", c.border_size, 10.0), look)];
        if !is_lume {
            for (i, (title, roles)) in ROWS.iter().enumerate() {
                let stored = deco::border_hex(&colors, mode, roles[0]);
                let swatch_color = crate::look::parse_hex(&stored).unwrap_or(look.fg_subtle);
                let edge = look.card_edge;
                let swatch = widget::mouse_area(
                    widget::container(widget::Space::new())
                        .width(24)
                        .height(24)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                            background: Some(Background::Color(swatch_color)),
                            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
                            ..Default::default()
                        }))),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_press(Msg::BorderPick(i));
                let value = self.border_edit[i].clone().unwrap_or(stored);
                let input = widget::text_input("#rrggbb", value)
                    .on_input(move |s| Msg::BorderEdit(i, s))
                    .on_submit(move |_| Msg::BorderSubmit(i))
                    .width(Length::Fixed(96.0));
                let suffix = widget::row::with_children(vec![
                    lume_ui::told::called("Choose Color", swatch),
                    widgets::text_field(input, 13.0, widgets::FieldEdge::Filled, look).into(),
                ])
                .spacing(8)
                .align_y(Alignment::Center);
                let sub = if look.dark { "Color in dark mode" } else { "Color in light mode" };
                border_rows.push(row(*title, Some(sub.into()), suffix, look));
            }
        }
        items.push(group("Border", card(border_rows, look), look));

        if !Self::overrides(ctx).is_empty() || !self.staged.is_empty() {
            let reset_sub = if is_lume {
                "Discards this page's tweaks and restores LumeOS defaults, but for the sidebars' and the toolbar's opacity"
            } else {
                "Discards this page's tweaks and returns to defaults"
            };
            items.push(card(
                vec![row(
                    "Restore defaults",
                    Some(reset_sub.into()),
                    small_button("Restore", Some(Msg::Reset), look),
                    look,
                )],
                look,
            ));
        }
        items
    }

    /// lume-comp: the windows are opaque but for the sidebar or toolbar of these apps,
    /// by their exceptions (`lume_ui::sidebar`).
    fn sidebars_card<'a>(ctx: &'a Ctx) -> Element<'a, Msg> {
        let look: &Look = &ctx.look;
        // On unless it says otherwise, as for lume-comp.
        let blur = ctx.store.bool("blur_enabled", true);
        let list = Self::exceptions(ctx);
        let rows = deco::SIDEBARS
            .iter()
            .map(|&(class, title)| {
                let (active, inactive) = deco::sidebar_opacity(&list, &Self::overrides(ctx), class);
                let pct = |v: f64| (v * 100.0).round() as f32;
                let (act, inact) = (pct(active), pct(inactive));
                let suffix = widget::row::with_children(vec![
                    said_of("Focused", look),
                    stepper(act, 50.0..=100.0, 5.0, move |v| Msg::Exception(class.to_string(), v, inact), look)
                        .suffix("%")
                        .enabled(blur)
                        .view(),
                    said_of("Unfocused", look),
                    stepper(inact, 50.0..=100.0, 5.0, move |v| Msg::Exception(class.to_string(), act, v), look)
                        .suffix("%")
                        .enabled(blur)
                        .view(),
                ])
                .spacing(8)
                .align_y(Alignment::Center);
                let sub = if blur { "Below 100%, what is behind shows through, blurred" } else { "Needs Blur, in Appearance" };
                row(title, Some(sub.into()), suffix, look)
            })
            .collect();
        card(rows, look)
    }

    fn exceptions_card<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look: &Look = &ctx.look;
        let new = widgets::nevoa();
        let says = text::<Msg>(
            "These apps ignore the opacity above and keep their own, focused and unfocused. Every other window follows the opacity above.",
            11.0,
            look.fg_subtle,
            Weight::Normal,
        );
        // In the new look the card gives each its height and the line over it.
        let line = |row: widget::Row<'a, Msg, cosmic::Theme>| -> Element<'a, Msg> { if new { row.into() } else { row.height(44).into() } };
        let mut rows: Vec<Element<'a, Msg>> = vec![if new { widgets::words(says) } else { widget::container(says).padding([10, 0]).into() }];
        for e in Self::exceptions(ctx) {
            let (act, inact) = ((e.active * 100.0).round() as f32, (e.inactive * 100.0).round() as f32);
            let (c1, c2, c3) = (e.class.clone(), e.class.clone(), e.class.clone());
            let remove = widget::button::custom(widget::icon::from_name("window-close-symbolic").size(14))
                .padding(6)
                .on_press(Msg::RemoveException(c3))
                .class(widgets::button_class(look, 7.0));
            rows.push(line(
                widget::row::with_children(vec![
                    widgets::words(widget::container(label(e.class, 13.0, look.fg)).width(Length::Fill).clip(true)),
                    said_of("Focused", look),
                    stepper(act, 50.0..=100.0, 1.0, move |v| Msg::Exception(c1.clone(), v, inact), look).suffix("%").view(),
                    said_of("Unfocused", look),
                    stepper(inact, 50.0..=100.0, 1.0, move |v| Msg::Exception(c2.clone(), act, v), look).suffix("%").view(),
                    remove.into(),
                ])
                .spacing(8)
                .align_y(Alignment::Center),
            ));
        }
        let has = self.add_options.len() > 1;
        let mut add = widget::row::with_capacity(2).spacing(10).align_y(Alignment::Center).push(widgets::words(
            widget::container(label(if has { "Add an open app" } else { "Open the app to add it here" }, 13.0, look.fg))
                .width(Length::Fill),
        ));
        if has {
            add = add.push(crate::widgets::select(&self.add_options, Some(0), Msg::AddException, look));
        }
        rows.push(line(add));
        if new {
            return card(rows, look);
        }
        let mut col = widget::column::with_capacity(2 * rows.len()).spacing(0);
        for (i, row) in rows.into_iter().enumerate() {
            if i > 0 {
                col = col.push(widgets::fill(look.row_divider, Length::Fill, 1));
            }
            col = col.push(row);
        }
        card_raw(col, look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        if self.tab() == Tab::Focus && self.sandbox_pending.is_some() {
            lume_ui::anim::frames().map(|_| Msg::SandboxFrame)
        } else {
            Subscription::none()
        }
    }
}

// ---------------------------------------------------------------------------
// Interactive 2-Window Hover Focus Sandbox Canvas
// ---------------------------------------------------------------------------

struct SandboxCanvas {
    focused: SandboxWin,
    raised: SandboxWin,
    hovered: Option<SandboxWin>,
    hover_focus: bool,
    hover_delay_ms: u32,
    pending_target: Option<SandboxWin>,
    progress: Option<f32>,
    dark: bool,
    accent: Color,
    fg: Color,
    fg_subtle: Color,
    /// Of the window's buttons, without the focus and with it.
    signs: [(Color, Color); 2],
    /// How opaque the shadow of the focused window is, and the one of the other.
    shadows: [f32; 2],
}

/// The opacity of the preview's shadows, focused and not, following the settings.
fn preview_shadows(current: &Current, dark: bool) -> [f32; 2] {
    if !current.shadow_enabled {
        return [0.0; 2];
    }
    let [focused, unfocused] = if dark { [0.44, 0.26] } else { [0.16, 0.09] };
    let strength = |pct: i64| pct as f32 / deco::DEFAULT_SHADOW_STRENGTH as f32;
    [focused * strength(current.shadow_focused), unfocused * strength(current.shadow_unfocused)]
}

#[derive(Default)]
struct SandboxCanvasState {
    last_hovered: Option<SandboxWin>,
}

fn sandbox_rects(size: Size) -> (Rectangle, Rectangle) {
    let w = size.width.max(240.0);
    let win_w = (w * 0.47).clamp(172.0, 276.0);
    let win_h = 98.0;
    let pair_w = (win_w * 1.64).min((w - 32.0).max(win_w));
    let left_x = ((w - pair_w) * 0.5).max(16.0);
    let right_x = (left_x + pair_w - win_w).max(left_x + 34.0);
    let files = Rectangle { x: left_x, y: 24.0, width: win_w, height: win_h };
    let terminal = Rectangle { x: right_x, y: 52.0, width: win_w, height: win_h };
    (files, terminal)
}

fn hit_sandbox_win(local: Point, size: Size, raised: SandboxWin) -> Option<SandboxWin> {
    let (files, terminal) = sandbox_rects(size);
    let order = match raised {
        SandboxWin::Files => [(SandboxWin::Files, files), (SandboxWin::Terminal, terminal)],
        SandboxWin::Terminal => [(SandboxWin::Terminal, terminal), (SandboxWin::Files, files)],
    };
    for (win, rect) in order {
        if rect.contains(local) {
            return Some(win);
        }
    }
    None
}

fn rrect(rect: Rectangle, r: f32) -> Path {
    let r = r.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
    Path::rounded_rectangle(rect.position(), rect.size(), Radius::from(r))
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for SandboxCanvas {
    type State = SandboxCanvasState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Msg>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(local) = cursor.position_in(bounds)
                    && let Some(win) = hit_sandbox_win(local, bounds.size(), self.raised)
                {
                    state.last_hovered = Some(win);
                    return Some(Action::publish(Msg::SandboxClick(win)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = cursor
                    .position_in(bounds)
                    .and_then(|local| hit_sandbox_win(local, bounds.size(), self.raised));
                if hovered != state.last_hovered {
                    state.last_hovered = hovered;
                    return Some(Action::publish(Msg::SandboxHover(hovered)));
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.last_hovered.is_some() {
                    state.last_hovered = None;
                    return Some(Action::publish(Msg::SandboxHover(None)));
                }
            }
            _ => {}
        }
        None
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;

        // 1. Subtle Tahoe desktop gradient background clipped to the card's corner radius.
        let bg_rect = Rectangle::new(Point::ORIGIN, bounds.size());
        let bg_path = rrect(bg_rect, widgets::RADIUS_GROUP - 1.0);
        let bg_grad = if self.dark {
            CanvasLinear::new(Point::new(0.0, 0.0), Point::new(w, h))
                .add_stop(0.0, Color::from_rgb8(0x14, 0x1A, 0x28))
                .add_stop(0.55, Color::from_rgb8(0x1A, 0x22, 0x35))
                .add_stop(1.0, Color::from_rgb8(0x19, 0x1D, 0x2B))
        } else {
            CanvasLinear::new(Point::new(0.0, 0.0), Point::new(w, h))
                .add_stop(0.0, Color::from_rgb8(0xDC, 0xE7, 0xF7))
                .add_stop(0.55, Color::from_rgb8(0xEA, 0xF0, 0xFA))
                .add_stop(1.0, Color::from_rgb8(0xE2, 0xE6, 0xF5))
        };
        frame.fill(&bg_path, Fill::from(Gradient::Linear(bg_grad)));

        // Soft accent wash kept well inside the card's rounded corners.
        frame.fill(
            &Path::circle(Point::new(w * 0.78, h * 0.38), 54.0),
            Color { a: if self.dark { 0.11 } else { 0.08 }, ..self.accent },
        );
        frame.fill(
            &Path::circle(Point::new(w * 0.22, h * 0.64), 50.0),
            Color { a: if self.dark { 0.08 } else { 0.06 }, ..self.accent },
        );

        // Subtle mini top bar across the desktop preview.
        let bar_h = 15.0;
        let bar_path = Path::rounded_rectangle(
            Point::ORIGIN,
            Size::new(w, bar_h),
            Radius {
                top_left: widgets::RADIUS_GROUP - 1.0,
                top_right: widgets::RADIUS_GROUP - 1.0,
                bottom_right: 0.0,
                bottom_left: 0.0,
            },
        );
        frame.fill(
            &bar_path,
            if self.dark {
                Color::from_rgba(0.06, 0.08, 0.12, 0.55)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.55)
            },
        );
        let bar_ink = Color { a: 0.45, ..self.fg };
        frame.fill(&Path::circle(Point::new(14.0, bar_h * 0.5), 2.5), bar_ink);
        frame.fill(
            &rrect(Rectangle::new(Point::new(22.0, bar_h * 0.5 - 2.0), Size::new(26.0, 4.0)), 2.0),
            Color { a: 0.25, ..self.fg },
        );
        frame.fill(
            &rrect(Rectangle::new(Point::new(w - 38.0, bar_h * 0.5 - 2.0), Size::new(24.0, 4.0)), 2.0),
            Color { a: 0.28, ..self.fg },
        );

        // 2. Two overlapping mini windows drawn in separate Frames so the rear
        // window's text never renders above the front window's opaque body.
        let (files_rect, term_rect) = sandbox_rects(bounds.size());
        let (back_win, back_rect, front_win, front_rect) = match self.raised {
            SandboxWin::Files => (SandboxWin::Terminal, term_rect, SandboxWin::Files, files_rect),
            SandboxWin::Terminal => (SandboxWin::Files, files_rect, SandboxWin::Terminal, term_rect),
        };
        self.draw_window(&mut frame, back_win, back_rect);

        let mut front_frame = Frame::new(renderer, bounds.size());
        self.draw_window(&mut front_frame, front_win, front_rect);

        // 3. Bottom status / hint pill.
        if !self.hover_focus {
            let pill_w = 278.0_f32.min(w - 24.0);
            let pill_h = 21.0;
            let pill_rect = Rectangle::new(
                Point::new((w - pill_w) * 0.5, h - pill_h - 6.0),
                Size::new(pill_w, pill_h),
            );
            let pill_bg = if self.dark {
                Color::from_rgba(0.08, 0.09, 0.13, 0.80)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.88)
            };
            let pill_edge = if self.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.14)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.12)
            };
            front_frame.fill(&rrect(pill_rect, pill_h * 0.5), pill_bg);
            front_frame.stroke(
                &rrect(pill_rect, pill_h * 0.5),
                Stroke::default().with_color(pill_edge).with_width(1.0),
            );
            front_frame.fill_text(canvas::Text {
                content: "Hover focus is Off — click a window to focus it".to_string(),
                position: pill_rect.center(),
                color: self.fg,
                size: Pixels(10.5),
                font: widgets::font(Weight::Medium),
                align_x: TextAlign::Center,
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
        } else {
            let hint = if self.hover_delay_ms == 0 {
                "Hover over the unfocused window to switch focus instantly".to_string()
            } else {
                format!("Hover over the unfocused window ({} ms) or click to focus", self.hover_delay_ms)
            };
            front_frame.fill_text(canvas::Text {
                content: hint,
                position: Point::new(w * 0.5, h - 14.0),
                color: Color { a: 0.78, ..self.fg_subtle },
                size: Pixels(10.5),
                font: widgets::font(Weight::Normal),
                align_x: TextAlign::Center,
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
        }

        // 4. Crisp white radial progress ring at the cursor while counting down.
        if let Some(progress) = self.progress {
            let fallback_center = match self.pending_target {
                Some(SandboxWin::Files) => files_rect.center(),
                Some(SandboxWin::Terminal) => term_rect.center(),
                None => Point::new(w * 0.5, h * 0.5),
            };
            let center = cursor.position_in(bounds).unwrap_or(fallback_center);
            front_frame.fill(
                &Path::circle(center, 14.0),
                Color::from_rgba(0.0, 0.0, 0.0, 0.42),
            );
            front_frame.stroke(
                &Path::circle(center, 10.5),
                Stroke::default().with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.28)).with_width(2.2),
            );
            let sweep = progress.clamp(0.02, 1.0) * TAU;
            let arc = Path::new(|b| {
                b.arc(Arc {
                    center,
                    radius: 10.5,
                    start_angle: Radians(-FRAC_PI_2),
                    end_angle: Radians(-FRAC_PI_2 + sweep),
                });
            });
            front_frame.stroke(
                &arc,
                Stroke::default()
                    .with_color(Color::WHITE)
                    .with_width(2.6)
                    .with_line_cap(LineCap::Round),
            );
        }

        vec![frame.into_geometry(), front_frame.into_geometry()]
    }

    fn mouse_interaction(&self, _state: &Self::State, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if let Some(local) = cursor.position_in(bounds)
            && hit_sandbox_win(local, bounds.size(), self.raised).is_some()
        {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

impl SandboxCanvas {
    fn draw_window(&self, frame: &mut Frame<cosmic::Renderer>, win: SandboxWin, rect: Rectangle) {
        let is_focused = self.focused == win;
        let is_hovered = self.hovered == Some(win);
        let radius = 10.0;

        // Soft layered elevation shadow, the one of the focused window is deeper like on screen.
        let [focused_shadow, unfocused_shadow] = self.shadows;
        let shadow_alpha = if is_focused { focused_shadow } else { unfocused_shadow };
        if shadow_alpha > 0.0 {
            let shadow_rect = Rectangle {
                x: rect.x - 1.0,
                y: rect.y + if is_focused { 5.0 } else { 3.0 },
                width: rect.width + 2.0,
                height: rect.height + 2.0,
            };
            frame.fill(&rrect(shadow_rect, radius + 1.0), Color::from_rgba(0.0, 0.0, 0.0, shadow_alpha));
        }

        // Window background surface.
        let body_bg = if self.dark {
            if is_focused { Color::from_rgb8(0x23, 0x27, 0x33) } else { Color::from_rgb8(0x1B, 0x1E, 0x28) }
        } else if is_focused {
            Color::WHITE
        } else {
            Color::from_rgb8(0xF1, 0xF4, 0xF9)
        };
        frame.fill(&rrect(rect, radius), body_bg);

        // Titlebar band.
        let title_h = 24.0;
        let title_bg = if self.dark {
            if is_focused { Color::from_rgb8(0x2A, 0x2F, 0x3D) } else { Color::from_rgb8(0x21, 0x25, 0x31) }
        } else if is_focused {
            Color::from_rgb8(0xF6, 0xF8, 0xFC)
        } else {
            Color::from_rgb8(0xE8, 0xEC, 0xF4)
        };
        let title_path = Path::rounded_rectangle(
            rect.position(),
            Size::new(rect.width, title_h),
            Radius { top_left: radius, top_right: radius, bottom_right: 0.0, bottom_left: 0.0 },
        );
        frame.fill(&title_path, title_bg);

        // Titlebar bottom hairline.
        let divider = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.08)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.07)
        };
        frame.fill(
            &Path::rectangle(Point::new(rect.x, rect.y + title_h), Size::new(rect.width, 1.0)),
            divider,
        );

        // The new look's buttons are at the right, today's at the left.
        let new = widgets::nevoa();
        let signs_w = if new { mini::window_signs(frame, rect.x + rect.width - 6.0, rect.y + title_h * 0.5, 13.0, self.signs[usize::from(is_focused)]) } else { 0.0 };
        let dots = if is_focused {
            [
                Color::from_rgb8(0xFF, 0x5F, 0x56),
                Color::from_rgb8(0xFF, 0xBD, 0x2E),
                Color::from_rgb8(0x27, 0xC9, 0x3F),
            ]
        } else {
            let muted = if self.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.18)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.14)
            };
            [muted, muted, muted]
        };
        for (i, dot_color) in dots.into_iter().enumerate().filter(|_| !new) {
            frame.fill(
                &Path::circle(Point::new(rect.x + 12.0 + i as f32 * 10.5, rect.y + title_h * 0.5), 3.2),
                dot_color,
            );
        }

        // Window title.
        let title = match win {
            SandboxWin::Files => "Files",
            SandboxWin::Terminal => "Terminal",
        };
        frame.fill_text(canvas::Text {
            content: title.to_string(),
            position: Point::new(rect.x + if new { 12.0 } else { 47.0 }, rect.y + title_h * 0.5),
            color: if is_focused { self.fg } else { self.fg_subtle },
            size: Pixels(10.5),
            font: widgets::font(Weight::Semibold),
            align_x: TextAlign::Left,
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });

        // "Focused" accent pill on the active window.
        if is_focused {
            let pill_w = 50.0;
            let pill_h = 15.0;
            let pill = Rectangle::new(
                Point::new(rect.x + rect.width - pill_w - 7.0 - signs_w, rect.y + (title_h - pill_h) * 0.5),
                Size::new(pill_w, pill_h),
            );
            frame.fill(&rrect(pill, pill_h * 0.5), self.accent);
            frame.fill_text(canvas::Text {
                content: "Focused".to_string(),
                position: pill.center(),
                color: Color::WHITE,
                size: Pixels(8.8),
                font: widgets::font(Weight::Semibold),
                align_x: TextAlign::Center,
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
        }

        // Content skeleton lines tailored to each window.
        let body_y = rect.y + title_h + 1.0;
        let body_h = rect.height - title_h - 1.0;
        let skel_strong = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, if is_focused { 0.16 } else { 0.09 })
        } else {
            Color::from_rgba(0.06, 0.09, 0.17, if is_focused { 0.13 } else { 0.07 })
        };
        let skel_soft = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, if is_focused { 0.09 } else { 0.05 })
        } else {
            Color::from_rgba(0.06, 0.09, 0.17, if is_focused { 0.075 } else { 0.04 })
        };

        match win {
            SandboxWin::Files => {
                // Left mini sidebar strip.
                let side_w = 52.0;
                let side_path = Path::rounded_rectangle(
                    Point::new(rect.x, body_y),
                    Size::new(side_w, body_h),
                    Radius { top_left: 0.0, top_right: 0.0, bottom_right: 0.0, bottom_left: radius },
                );
                frame.fill(
                    &side_path,
                    if self.dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.03)
                    } else {
                        Color::from_rgba(0.06, 0.09, 0.17, 0.035)
                    },
                );
                frame.fill(
                    &Path::rectangle(Point::new(rect.x + side_w, body_y), Size::new(1.0, body_h)),
                    divider,
                );
                for (idx, frac) in [0.68_f32, 0.52, 0.60].into_iter().enumerate() {
                    let y = body_y + 11.0 + idx as f32 * 18.0;
                    let fill = if idx == 0 && is_focused {
                        Color { a: 0.35, ..self.accent }
                    } else {
                        skel_soft
                    };
                    frame.fill(
                        &rrect(Rectangle::new(Point::new(rect.x + 9.0, y), Size::new((side_w - 18.0) * frac, 6.0)), 3.0),
                        fill,
                    );
                }

                // Right file rows.
                let content_x = rect.x + side_w + 12.0;
                let avail_w = (rect.width - side_w - 24.0).max(40.0);
                for (idx, frac) in [0.76_f32, 0.58, 0.68].into_iter().enumerate() {
                    let y = body_y + 10.0 + idx as f32 * 19.0;
                    let icon_col = if idx == 0 && is_focused {
                        Color { a: 0.75, ..self.accent }
                    } else {
                        skel_strong
                    };
                    frame.fill(&rrect(Rectangle::new(Point::new(content_x, y), Size::new(9.0, 8.0)), 2.5), icon_col);
                    frame.fill(
                        &rrect(
                            Rectangle::new(Point::new(content_x + 15.0, y + 1.0), Size::new((avail_w - 15.0) * frac, 6.0)),
                            3.0,
                        ),
                        if idx == 0 { skel_strong } else { skel_soft },
                    );
                }
            }
            SandboxWin::Terminal => {
                // Darker terminal canvas inset.
                let inset = Path::rounded_rectangle(
                    Point::new(rect.x, body_y),
                    Size::new(rect.width, body_h),
                    Radius { top_left: 0.0, top_right: 0.0, bottom_right: radius, bottom_left: radius },
                );
                frame.fill(
                    &inset,
                    if self.dark {
                        Color::from_rgba(0.05, 0.06, 0.09, 0.45)
                    } else {
                        Color::from_rgba(0.07, 0.09, 0.14, 0.045)
                    },
                );
                let x = rect.x + 12.0;
                let avail_w = (rect.width - 28.0).max(40.0);
                let prompt_color = if is_focused {
                    mix(Color::from_rgb8(0x30, 0xD1, 0x58), self.accent, 0.35)
                } else {
                    skel_strong
                };
                for (idx, (has_prompt, frac)) in [(true, 0.62_f32), (false, 0.80), (true, 0.44)].into_iter().enumerate() {
                    let y = body_y + 12.0 + idx as f32 * 18.0;
                    let bar_x = if has_prompt {
                        frame.fill(&Path::circle(Point::new(x + 3.0, y + 3.0), 2.5), prompt_color);
                        x + 11.0
                    } else {
                        x + 4.0
                    };
                    let bar_w = (avail_w - (bar_x - x)) * frac;
                    frame.fill(
                        &rrect(Rectangle::new(Point::new(bar_x, y), Size::new(bar_w, 6.0)), 3.0),
                        if has_prompt { skel_strong } else { skel_soft },
                    );
                    if idx == 2 && is_focused {
                        frame.fill(
                            &rrect(Rectangle::new(Point::new(bar_x + bar_w + 5.0, y - 1.0), Size::new(5.0, 8.0)), 1.5),
                            self.accent,
                        );
                    }
                }
            }
        }

        // Window border & focus ring.
        if is_focused {
            frame.stroke(
                &rrect(
                    Rectangle { x: rect.x - 1.0, y: rect.y - 1.0, width: rect.width + 2.0, height: rect.height + 2.0 },
                    radius + 1.0,
                ),
                Stroke::default().with_color(Color { a: 0.24, ..self.accent }).with_width(3.0),
            );
            frame.stroke(
                &rrect(rect, radius),
                Stroke::default().with_color(self.accent).with_width(1.75),
            );
        } else if is_hovered && self.hover_focus {
            frame.stroke(
                &rrect(rect, radius),
                Stroke::default().with_color(Color { a: 0.50, ..self.accent }).with_width(1.25),
            );
        } else {
            let edge = if self.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.12)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.12)
            };
            frame.stroke(&rrect(rect, radius), Stroke::default().with_color(edge).with_width(1.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_new_look_on_lume_comp_leaves_out_what_nobody_reads() {
        for &control in UNREAD {
            assert!(!shows(control, true, true), "{control:?}");
            assert!(shows(control, false, true) && shows(control, true, false) && shows(control, false, false), "{control:?}");
        }
    }

    #[test]
    fn night_light_is_shown_where_the_compositor_said_it_can() {
        assert_eq!([None, Some(false), Some(true)].map(|can| night_light(true, can)), [false, false, true]);
        assert!([None, Some(false), Some(true)].into_iter().all(|can| night_light(false, can)), "today's look stays as it is");
    }

    /// What is left out, with values no control could give, after the pages
    /// open and their other controls change (Motion has its own test).
    #[test]
    fn the_pages_leave_what_is_stored_of_the_ones_left_out() {
        use crate::pages::{PageScroll, keyboard, mouse};
        use lume_settings_core::store::Store;

        let file = std::env::temp_dir().join(format!("lume-settings-left-out-{}.json", std::process::id()));
        let stored = json!({
            "hypr_focus": {"hover_focus": true, "hover_delay_ms": 7777, "default_floating": false, "mine": 0.23},
            "hypr_input": {"numlockByDefault": true, "repeatRate": 30, "leftHanded": false},
        });
        std::fs::write(&file, stored.to_string()).unwrap();
        let look = Look::new(true, Color::from_rgb8(0x25, 0x63, 0xEB));
        let mut ctx = Ctx { store: Store::open(&file), look, goto: None, page_scroll: PageScroll::default() };

        // the tasks (what the compositor is told) are not run
        let (mut windows, _) = Page::new(&ctx);
        let _ = windows.update(Msg::SsdEnabled(false), &mut ctx);
        let _ = windows.update(Msg::Persist(windows.persist_gen), &mut ctx);
        let (mut keys, _) = keyboard::Page::new(&ctx);
        let _ = keys.update(keyboard::Msg::RepeatRate(41.0), &mut ctx);
        let (mut pointer, _) = mouse::Page::new(&ctx);
        let _ = pointer.update(mouse::Msg::LeftHanded(true), &mut ctx);

        let after = Store::open(&file);
        assert_eq!(after.get("hypr_decorations").unwrap()["ssdEnabled"], false);
        let input = after.get("hypr_input").unwrap();
        assert_eq!((&input["repeatRate"], &input["leftHanded"]), (&json!(41), &json!(true)));
        assert_eq!(input["numlockByDefault"], true);
        assert_eq!(after.get("hypr_focus"), stored.get("hypr_focus"));
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn the_preview_has_the_shadows_of_the_settings() {
        let mut current = Current::default();
        assert_eq!(preview_shadows(&current, true), [0.44, 0.26]);
        assert_eq!(preview_shadows(&current, false), [0.16, 0.09]);
        current.set("shadowFocused", &json!(100));
        current.set("shadowUnfocused", &json!(0));
        assert_eq!(preview_shadows(&current, true), [0.88, 0.0]);
        current.set("shadowEnabled", &json!(false));
        assert_eq!(preview_shadows(&current, true), [0.0, 0.0]);
    }
}
