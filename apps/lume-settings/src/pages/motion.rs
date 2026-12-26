//! Motion & Animations Studio (Samsung One UI Home Up–inspired live studio):
//! - Live 60 fps GPU preview stage (`Open / Close`, `Move (Spring)`,
//!   `Minimize`, `Workspaces`, `Popups`) with `0.25× Slow-Mo` & Replay;
//!   the playback steps inside the stage and plot canvases (`demo::Playhead`),
//!   one frame per refresh and only while it plays; what does not move is
//!   kept tessellated (`demo::Drawn`): no page view per frame, nothing at rest.
//! - 5 Home Up–style preset cards (`Lume Default`, `macOS Smooth`, `Snappy`,
//!   `Elastic`, `Reduced`) with miniature curve plots.
//! - Global enable switch & speed multiplier (`0.50× – 1.60×`).
//! - Interactive per-scene editor: draggable Bézier curve canvas (supports
//!   overshoot `y ∈ [-0.25, 1.35]`), analytical spring response plot, or
//!   minimize effect visualizer (`Genie`, `Scale`, `Suck`, `Slide`, `Fade`),
//!   plus a live monospace Hyprland Lua preview when running on Hyprland.
//! - Every change persists to `settings.json`, atomically updates
//!   `~/.config/lumeos/motion.json` for `lume-comp`, and (on Hyprland)
//!   regenerates `gui_overrides.lua` and applies live via `eval`.

use std::f32::consts::PI;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::border::Radius;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::gradient::Linear;
use cosmic::iced::widget::canvas::{
    self, Action, Canvas, Fill, Frame, Geometry, Gradient, LineCap, LineDash, LineJoin, Path, Stroke,
};
use cosmic::iced::widget::scrollable::{Direction, Scrollbar};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Font, Length, Pixels, Point, Rectangle, Size,
    Subscription, Task, mouse,
};
use cosmic::widget::{self, container};

use lume_settings_core::hypr_studio::{
    BezierAnim, CURVE_PRESETS, FocusConfig, MinimizeStyle, MotionConfig, MotionPreset, STYLES,
    ShortcutOverrides, cubic_bezier, eval_spring, save_lume_motion_config, write_gui_overrides,
};
use lume_settings_core::store::Store;
use lume_shell_core::hypr;
use lume_ui::shell::button::{Kind, Size as ButtonSize, button};
use lume_ui::text::Style as TextStyle;
use lume_ui::tokens;
use lume_shell_core::monitors::lume_wm;
use serde_json::Value;

use super::Ctx;
use super::decorations::{Unread, shown};
use crate::demo::{Drawn, Playhead, Run};
use crate::look::Look;
use crate::mini;
use crate::widgets::{
    self, RADIUS_GROUP, RADIUS_TOOLBAR, card, card_flush, group_title, page, slider, slider_row,
    small_button, switch_row, text, text_button,
};

const STAGE_H: f32 = 210.0;
const PLOT_SIZE: f32 = 192.0;
const DEBOUNCE_MS: u64 = 90;
const LOOP_PAUSE_MS: u64 = 650;

const GENIE_GRID_LABELS: &[&str] = &["12 × 12", "16 × 16", "24 × 24", "32 × 32"];
const GENIE_GRID_VALUES: &[u32] = &[12, 16, 24, 32];

/// How lume-comp opens a window: of all of [`STYLES`] it tells these three
/// apart, each with the style that says it best.
const EFFECTS: [(&str, &str); 3] = [("Pop in", "popin 92%"), ("Slide", "slide"), ("Fade", "fade")];
const EFFECT_NAMES: &[&str] = &[EFFECTS[0].0, EFFECTS[1].0, EFFECTS[2].0];

/// The one of [`EFFECTS`] a stored `style` is there (its `OpenStyle`).
fn effect_of(style: &str) -> usize {
    let style = style.trim().to_ascii_lowercase();
    if style.starts_with("slide") {
        1
    } else if style.starts_with("fade") {
        2
    } else {
        0
    }
}

/// Whether the page offers [`EFFECTS`] and not every one of [`STYLES`].
fn by_effect() -> bool {
    widgets::nevoa() && hypr::is_lume_comp()
}

/// Which transition scene is previewed & edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Open,
    Move,
    Genie,
    Workspace,
    Popup,
}

impl Scene {
    fn tuning_heading(self, minimize_style: MinimizeStyle) -> &'static str {
        match self {
            Scene::Open => "Open / Close Tuning (Bézier Curve)",
            Scene::Move => "Move / Retile Tuning (Spring Physics)",
            Scene::Genie => match minimize_style {
                MinimizeStyle::Genie => "Minimize Tuning (Genie Effect)",
                MinimizeStyle::Scale => "Minimize Tuning (Scale Effect)",
                MinimizeStyle::Suck => "Minimize Tuning (Suck Effect)",
                MinimizeStyle::Slide => "Minimize Tuning (Slide Effect)",
                MinimizeStyle::Fade => "Minimize Tuning (Fade Effect)",
            },
            Scene::Workspace => "Workspace Transition Tuning (Bézier Curve)",
            Scene::Popup => "Popups & Layers Tuning (Bézier Curve)",
        }
    }
}

/// Where `MotionConfig` is in settings.json.
const MOTION_KEY: &str = "hypr_motion";

/// Local copy-safe preset identifier mapped to `MotionPreset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetId {
    LumeDefault,
    MacosSmooth,
    Snappy,
    Elastic,
    Reduced,
}

impl PresetId {
    const ALL: [PresetId; 5] = [
        PresetId::LumeDefault,
        PresetId::MacosSmooth,
        PresetId::Snappy,
        PresetId::Elastic,
        PresetId::Reduced,
    ];

    fn to_preset(self) -> MotionPreset {
        match self {
            PresetId::LumeDefault => MotionPreset::LumeDefault,
            PresetId::MacosSmooth => MotionPreset::MacosSmooth,
            PresetId::Snappy => MotionPreset::Snappy,
            PresetId::Elastic => MotionPreset::Elastic,
            PresetId::Reduced => MotionPreset::Reduced,
        }
    }

    fn label(self) -> &'static str {
        match self {
            PresetId::LumeDefault => "Lume Default",
            PresetId::MacosSmooth => crate::widgets::said("macOS Smooth", "Smooth"),
            PresetId::Snappy => "Snappy",
            PresetId::Elastic => "Elastic",
            PresetId::Reduced => "Reduced",
        }
    }

    fn meta(self) -> &'static str {
        match self {
            PresetId::LumeDefault => "180 ms · 5%",
            PresetId::MacosSmooth => "220 ms · 0%",
            PresetId::Snappy => "120 ms · 0%",
            PresetId::Elastic => "240 ms · 11%",
            PresetId::Reduced => "Instant",
        }
    }

    /// Miniature Bézier control points for the preset card icon (`None` = instant step).
    fn icon_pts(self) -> Option<[f32; 4]> {
        match self {
            PresetId::LumeDefault => Some([0.50, 0.90, 0.10, 1.16]),
            PresetId::MacosSmooth => Some([0.05, 0.70, 0.10, 1.00]),
            PresetId::Snappy => Some([0.15, 0.00, 0.10, 1.00]),
            PresetId::Elastic => Some([0.42, 0.95, 0.14, 1.28]),
            PresetId::Reduced => None,
        }
    }
}

pub struct Page {
    cfg: MotionConfig,
    scene: Scene,
    slow_mo: bool,
    loop_mode: bool,
    loop_gen: u64,
    playing: bool,
    /// The playback the stage and the plots show (at rest: its end).
    run: Run,
    runs: u64,
    anim_dir: bool,
    curve_names: Vec<String>,
    /// The two themes' wallpapers, for the stage (the new look's).
    walls: [(String, Option<widget::image::Handle>); 2],
    apply_gen: u64,
    show_lua: bool,
    copied_lua: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Walls([(String, Option<widget::image::Handle>); 2]),
    SelectScene(Scene),
    ToggleSlowMo,
    ToggleLoop,
    LoopNext(u64),
    Replay,
    /// The stage's playback `run.id` reached its end.
    Ended(u64),
    ApplyPreset(PresetId),
    SetEnabled(bool),
    SetGlobalSpeed(f32),
    SetStyle(usize),
    SetDurMs(f32),
    SetCurveTemplate(usize),
    BezierDrag(u8, f32, f32),
    BezierDragEnd,
    SetSpringSettle(f32),
    SetSpringBounce(f32),
    SetMinimizeStyle(MinimizeStyle),
    SetGenieDur(f32),
    SetGenieCurve(f32),
    SetGenieGrid(usize),
    SliderReleased,
    FlushApply(u64),
    ToggleLuaPreview,
    CopyLua,
    ClearCopied,
    Done,
}

/// The user's wallpapers, twice as fine as the stage shows them. Today's
/// stage has none.
fn walls() -> Task<Msg> {
    if !widgets::nevoa() {
        return Task::none();
    }
    Task::future(async {
        let (w, h) = (2.0 * widgets::PAGE_MAX_W, 2.0 * STAGE_H);
        Msg::Walls(tokio::task::spawn_blocking(move || mini::walls(w as u32, h as u32)).await.unwrap_or_default())
    })
}

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn bezier_matches(a: &BezierAnim, b: &BezierAnim) -> bool {
    a.style == b.style
        && a.dur_ms == b.dur_ms
        && approx_eq(a.pts[0], b.pts[0], 0.02)
        && approx_eq(a.pts[1], b.pts[1], 0.02)
        && approx_eq(a.pts[2], b.pts[2], 0.02)
        && approx_eq(a.pts[3], b.pts[3], 0.02)
}

/// `next` with what the page does not show as it was in `cfg`.
fn with_hidden_of(cfg: &MotionConfig, mut next: MotionConfig, shown: impl Fn(Unread) -> bool) -> MotionConfig {
    if !shown(Unread::WorkspaceMotion) {
        next.workspace = cfg.workspace.clone();
    }
    if !shown(Unread::PopupMotion) {
        next.popup = cfg.popup.clone();
    }
    if !shown(Unread::GenieMesh) {
        next.genie.grid = cfg.genie.grid;
    }
    next
}

/// Puts back in `next` what `stored` has (or has not) of a control the page
/// does not show: reading it clamps and rounds, and nobody changed it here.
fn keep_hidden(stored: &Value, next: &mut Value, shown: impl Fn(Unread) -> bool) {
    let put = |was: Option<&Value>, now: &mut Value, key: &str| {
        let Some(now) = now.as_object_mut() else { return };
        match was {
            Some(was) => now.insert(key.to_string(), was.clone()),
            None => now.remove(key),
        };
    };
    if !shown(Unread::WorkspaceMotion) {
        put(stored.get("workspace"), next, "workspace");
    }
    if !shown(Unread::PopupMotion) {
        put(stored.get("popup"), next, "popup");
    }
    if !shown(Unread::GenieMesh) {
        put(stored.get("genie").and_then(|g| g.get("grid")), &mut next["genie"], "grid");
    }
}

/// Stores `cfg`, what the page does not show left as it is in the file.
fn save(cfg: &MotionConfig, store: &mut Store, shown: impl Fn(Unread) -> bool) {
    let done = store.write_with(|all| {
        let mut next = cfg.to_json();
        keep_hidden(all.get(MOTION_KEY).unwrap_or(&Value::Null), &mut next, shown);
        all.insert(MOTION_KEY.to_string(), next);
    });
    if let Err(e) = done {
        log::warn!("settings.json {MOTION_KEY}: {e}");
    }
}

fn config_matches_preset(cfg: &MotionConfig, preset: PresetId) -> bool {
    let target = with_hidden_of(cfg, MotionConfig::from_preset(preset.to_preset()), shown);
    if !target.enabled {
        return !cfg.enabled;
    }
    cfg.enabled
        && approx_eq(cfg.global_speed, target.global_speed, 0.02)
        && bezier_matches(&cfg.open, &target.open)
        && bezier_matches(&cfg.workspace, &target.workspace)
        && bezier_matches(&cfg.popup, &target.popup)
        && approx_eq(cfg.spring.settle_ms, target.spring.settle_ms, 5.0)
        && approx_eq(cfg.spring.bounce_pct, target.spring.bounce_pct, 0.3)
        && cfg.genie.style == target.genie.style
        && cfg.genie.duration_ms == target.genie.duration_ms
        && approx_eq(cfg.genie.curve, target.genie.curve, 0.03)
}

async fn apply_hypr_lua(snippet: String) {
    if snippet.trim().is_empty() {
        return;
    }
    let req = format!("eval {snippet}");
    match hypr::request(&req).await {
        Ok(r) if !r.trim().is_empty() && r.trim() != "ok" => {
            log::warn!("hyprland motion eval: {}", r.trim());
        }
        Err(e) => log::warn!("hyprland motion eval failed: {e}"),
        _ => {}
    }
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let cfg = MotionConfig::load(&ctx.store);
        let curve_names = CURVE_PRESETS.iter().map(|(name, _)| (*name).to_string()).collect();
        let mut page = Page {
            cfg,
            scene: Scene::Open,
            slow_mo: false,
            // On at first, as it always was: the stage plays over and over
            // while the window is looked at (`demo::Playhead` holds the next
            // play while it is not), and the Loop button stops it.
            loop_mode: true,
            loop_gen: 0,
            playing: false,
            run: Run::REST,
            runs: 0,
            anim_dir: true,
            curve_names,
            walls: Default::default(),
            apply_gen: 0,
            show_lua: false,
            copied_lua: false,
        };
        page.replay();
        (page, walls())
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.cfg = MotionConfig::load(&ctx.store);
        self.replay();
        walls()
    }

    pub fn left(&mut self) {
        self.playing = false;
        self.loop_gen = self.loop_gen.wrapping_add(1);
    }

    fn active_bezier(&self) -> &BezierAnim {
        match self.scene {
            Scene::Workspace => &self.cfg.workspace,
            Scene::Popup => &self.cfg.popup,
            _ => &self.cfg.open,
        }
    }

    fn active_bezier_mut(&mut self) -> &mut BezierAnim {
        match self.scene {
            Scene::Workspace => &mut self.cfg.workspace,
            Scene::Popup => &mut self.cfg.popup,
            _ => &mut self.cfg.open,
        }
    }

    fn playback_duration_ms(&self) -> f32 {
        if !self.cfg.enabled {
            return 1.0;
        }
        let base_ms = match self.scene {
            Scene::Move => (self.cfg.spring.settle_ms * 1.45).max(250.0),
            Scene::Genie => self.cfg.genie.duration_ms as f32 * self.cfg.global_speed,
            _ => self.active_bezier().dur_ms as f32 * self.cfg.global_speed,
        };
        let speed_mul = if self.slow_mo { 4.0 } else { 1.0 };
        (base_ms * speed_mul).max(16.0)
    }

    fn replay(&mut self) {
        self.loop_gen = self.loop_gen.wrapping_add(1);
        self.anim_dir = !self.anim_dir;
        self.playing = self.cfg.enabled;
        self.run = if self.cfg.enabled {
            self.runs += 1;
            Run::new(self.runs, self.playback_duration_ms())
        } else {
            Run::REST
        };
    }

    fn schedule_loop_next(&mut self) -> Task<Msg> {
        if !self.loop_mode || !self.cfg.enabled {
            return Task::none();
        }
        self.loop_gen = self.loop_gen.wrapping_add(1);
        let generation = self.loop_gen;
        let pause_ms = if self.slow_mo { LOOP_PAUSE_MS + 250 } else { LOOP_PAUSE_MS };
        Task::future(async move {
            tokio::time::sleep(Duration::from_millis(pause_ms)).await;
            Msg::LoopNext(generation)
        })
    }

    /// Saves to `ctx.store`, atomically updates `~/.config/lumeos/motion.json`,
    /// and applies live to the active compositor.
    fn commit_now(&mut self, ctx: &mut Ctx) -> Task<Msg> {
        self.apply_gen = self.apply_gen.wrapping_add(1);
        save(&self.cfg, &mut ctx.store, shown);
        if let Err(e) = save_lume_motion_config(&self.cfg) {
            log::warn!("save_lume_motion_config failed: {e}");
        }
        if hypr::is_lume_comp() {
            let enabled = self.cfg.enabled;
            ctx.set("hypr_animations", serde_json::json!(enabled));
            return Task::future(async move {
                if let Err(err) =
                    lume_wm::lume_comp::send_action(lume_wm::WmAction::SetAnimations { enabled }).await
                {
                    log::warn!("lume-comp set_animations: {err}");
                }
                Msg::Done
            });
        }
        let focus = FocusConfig::load(&ctx.store);
        let shortcuts = ShortcutOverrides::load(&ctx.store);
        if let Err(e) = write_gui_overrides(&self.cfg, &focus, &shortcuts) {
            log::warn!("write_gui_overrides failed: {e}");
        }
        let snippet = self.cfg.lua_eval_snippet();
        Task::future(async move {
            apply_hypr_lua(snippet).await;
            Msg::Done
        })
    }

    /// Debounced commit while dragging sliders or Bézier control points.
    fn schedule_commit(&mut self) -> Task<Msg> {
        self.apply_gen = self.apply_gen.wrapping_add(1);
        let generation = self.apply_gen;
        Task::future(async move {
            tokio::time::sleep(Duration::from_millis(DEBOUNCE_MS)).await;
            Msg::FlushApply(generation)
        })
    }

    fn stage_status_caption(&self) -> String {
        if !self.cfg.enabled {
            return "animations disabled · instant transitions".to_string();
        }
        let lume_comp = hypr::is_lume_comp();
        match self.scene {
            Scene::Move => {
                let (k, c, _, _) = self.cfg.spring.solve();
                let prefix = if lume_comp { "window move" } else { "windowsMove" };
                format!(
                    "{prefix} · spring(k={k}, c={c}) · {:.0} ms · {:.1}% bounce",
                    self.cfg.spring.settle_ms, self.cfg.spring.bounce_pct
                )
            }
            Scene::Genie => {
                let eff_ms = (self.cfg.genie.duration_ms as f32 * self.cfg.global_speed).round() as u32;
                let style = self.cfg.genie.style;
                let prefix = if lume_comp { "minimize" } else { "lume_winanim" };
                if style.uses_mesh() && !shown(Unread::GenieMesh) {
                    format!("{prefix} · {style} · {eff_ms} ms · curve {:.2}", self.cfg.genie.curve)
                } else if style.uses_mesh() {
                    format!(
                        "{prefix} · {style} {g}×{g} · {eff_ms} ms · curve {:.2}",
                        self.cfg.genie.curve,
                        g = self.cfg.genie.grid
                    )
                } else {
                    format!("{prefix} · {style} · {eff_ms} ms")
                }
            }
            Scene::Open | Scene::Workspace | Scene::Popup => {
                let anim = self.active_bezier();
                let leaf = match (lume_comp, self.scene) {
                    (true, Scene::Open) => "window open",
                    (true, Scene::Workspace) => "workspace switch",
                    (true, Scene::Popup) => "overlay",
                    (false, Scene::Open) => "windowsIn",
                    (false, Scene::Workspace) => "workspaces",
                    (false, Scene::Popup) => "layersIn",
                    _ => "window open",
                };
                let eff_ms = (anim.dur_ms as f32 * self.cfg.global_speed).round() as u32;
                let style = if by_effect() { EFFECTS[effect_of(&anim.style)].0 } else { anim.style.as_str() };
                format!("{leaf} · {style} · {eff_ms} ms · {}", anim.curve_name)
            }
        }
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Walls(walls) => self.walls = walls,
            Msg::SelectScene(scene) => {
                self.scene = scene;
                // Start Genie by minimizing first, Move left->right first.
                self.anim_dir = false;
                self.replay();
            }
            Msg::ToggleSlowMo => {
                self.slow_mo = !self.slow_mo;
                self.replay();
            }
            Msg::ToggleLoop => {
                self.loop_mode = !self.loop_mode;
                self.loop_gen = self.loop_gen.wrapping_add(1);
                if self.loop_mode && !self.playing && self.cfg.enabled {
                    self.replay();
                }
            }
            Msg::LoopNext(generation) => {
                if generation == self.loop_gen && self.loop_mode && self.cfg.enabled {
                    self.replay();
                }
            }
            Msg::Replay => {
                self.replay();
            }
            Msg::Ended(id) => {
                if self.playing && id == self.run.id {
                    self.playing = false;
                    return self.schedule_loop_next();
                }
            }
            Msg::ApplyPreset(preset) => {
                self.cfg = with_hidden_of(&self.cfg, MotionConfig::from_preset(preset.to_preset()), shown);
                self.replay();
                return self.commit_now(ctx);
            }
            Msg::SetEnabled(on) => {
                self.cfg.enabled = on;
                self.replay();
                return self.commit_now(ctx);
            }
            Msg::SetGlobalSpeed(speed) => {
                self.cfg.global_speed = ((speed * 20.0).round() / 20.0).clamp(0.50, 1.60);
                return self.schedule_commit();
            }
            // The effect in use already: what is stored may be another of its names.
            Msg::SetStyle(idx) if by_effect() => {
                if effect_of(&self.active_bezier().style) == idx {
                    self.replay();
                } else if let Some(&(_, style)) = EFFECTS.get(idx) {
                    self.active_bezier_mut().style = style.to_string();
                    self.replay();
                    return self.commit_now(ctx);
                }
            }
            Msg::SetStyle(idx) => {
                if let Some(&style) = STYLES.get(idx) {
                    self.active_bezier_mut().style = style.to_string();
                    self.replay();
                    return self.commit_now(ctx);
                }
            }
            Msg::SetDurMs(ms) => {
                let snapped = ((ms / 10.0).round() as u32 * 10).clamp(60, 420);
                self.active_bezier_mut().dur_ms = snapped;
                return self.schedule_commit();
            }
            Msg::SetCurveTemplate(idx) => {
                if let Some(&(name, pts)) = CURVE_PRESETS.get(idx) {
                    let anim = self.active_bezier_mut();
                    anim.curve_name = name.to_string();
                    anim.pts = pts;
                    self.replay();
                    return self.commit_now(ctx);
                }
            }
            Msg::BezierDrag(handle, x, y) => {
                let bx = (x * 100.0).round() / 100.0;
                let by = (y * 100.0).round() / 100.0;
                let anim = self.active_bezier_mut();
                if handle == 1 {
                    anim.pts[0] = bx.clamp(0.0, 1.0);
                    anim.pts[1] = by.clamp(-0.25, 1.35);
                } else {
                    anim.pts[2] = bx.clamp(0.0, 1.0);
                    anim.pts[3] = by.clamp(-0.25, 1.35);
                }
                return self.schedule_commit();
            }
            Msg::BezierDragEnd => {
                self.replay();
                return self.commit_now(ctx);
            }
            Msg::SetSpringSettle(ms) => {
                self.cfg.spring.settle_ms = ((ms / 10.0).round() * 10.0).clamp(100.0, 360.0);
                return self.schedule_commit();
            }
            Msg::SetSpringBounce(pct) => {
                self.cfg.spring.bounce_pct = ((pct * 2.0).round() / 2.0).clamp(0.0, 15.0);
                return self.schedule_commit();
            }
            Msg::SetMinimizeStyle(style) => {
                self.cfg.genie.style = style;
                self.anim_dir = false;
                self.replay();
                return self.commit_now(ctx);
            }
            Msg::SetGenieDur(ms) => {
                self.cfg.genie.duration_ms = ((ms / 10.0).round() as u32 * 10).clamp(140, 460);
                return self.schedule_commit();
            }
            Msg::SetGenieCurve(curve) => {
                self.cfg.genie.curve = ((curve * 20.0).round() / 20.0).clamp(0.30, 1.30);
                return self.schedule_commit();
            }
            Msg::SetGenieGrid(idx) => {
                if let Some(&grid) = GENIE_GRID_VALUES.get(idx) {
                    self.cfg.genie.grid = grid;
                    self.replay();
                    return self.commit_now(ctx);
                }
            }
            Msg::SliderReleased => {
                self.replay();
                return self.commit_now(ctx);
            }
            Msg::FlushApply(generation) => {
                if generation == self.apply_gen {
                    return self.commit_now(ctx);
                }
            }
            Msg::ToggleLuaPreview => {
                self.show_lua = !self.show_lua;
            }
            Msg::CopyLua => {
                self.copied_lua = true;
                let lua = self.cfg.to_lua();
                return Task::batch([
                    cosmic::iced::clipboard::write::<Msg>(lua),
                    Task::future(async {
                        tokio::time::sleep(Duration::from_millis(1800)).await;
                        Msg::ClearCopied
                    }),
                ]);
            }
            Msg::ClearCopied => {
                self.copied_lua = false;
            }
            Msg::Done => {}
        }
        Task::none()
    }

    /// Nothing: the playback steps inside its canvases.
    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;

        let mut blocks: Vec<Element<'a, Msg>> = vec![
            self.stage_card(look),
            self.preset_strip(look),
            self.global_card(look),
            self.tuning_section(look),
        ];
        if !hypr::is_lume_comp() {
            blocks.push(self.lua_disclosure_section(look));
        }
        blocks.push(widget::Space::new().height(8).into());

        page(blocks)
    }

    // -------------------------------------------------------------------------
    // 1. Live Preview Stage Card
    // -------------------------------------------------------------------------
    fn stage_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let mut scenes = vec![(Scene::Open, "Open / Close"), (Scene::Move, "Move (Spring)"), (Scene::Genie, "Minimize")];
        if shown(Unread::WorkspaceMotion) {
            scenes.push((Scene::Workspace, "Workspaces"));
        }
        if shown(Unread::PopupMotion) {
            scenes.push((Scene::Popup, "Popups"));
        }
        let scene_bar = widgets::segmented_control(
            &scenes,
            self.scene,
            Msg::SelectScene,
            true,
            look,
        );

        // The style lume-comp makes of the one stored.
        let style = &self.active_bezier().style;
        let shown_style = if by_effect() { EFFECTS[effect_of(style)].1.to_string() } else { style.clone() };
        let stage_prog = StageCanvas {
            sheet: widgets::nevoa().then(|| Sheet::of(look)),
            scene: self.scene,
            enabled: self.cfg.enabled,
            t: 1.0,
            run: self.run,
            dir: self.anim_dir,
            dark: look.dark,
            accent: look.accent,
            bezier_pts: self.active_bezier().pts,
            bezier_style: shown_style,
            spring_settle_ms: self.cfg.spring.settle_ms,
            spring_solve: self.cfg.spring.solve(),
            minimize_style: self.cfg.genie.style,
            genie_curve: self.cfg.genie.curve,
            genie_grid: self.cfg.genie.grid,
        };

        let stage_canvas: Element<'a, Msg> = Canvas::new(stage_prog)
            .width(Length::Fill)
            .height(Length::Fixed(STAGE_H))
            .into();

        if widgets::nevoa() {
            let wall = self.walls[usize::from(look.dark)].1.clone();
            let desktop = mini::desktop(wall, *look, mini::Shows::Dock, STAGE_SCREEN, Length::Fill, STAGE_H);
            let stage = cosmic::iced::widget::Stack::with_children(vec![desktop, stage_canvas]).width(Length::Fill);
            let small = |says, icon: Option<&str>, on: bool, msg| {
                let kind = if on { Kind::Chosen } else { Kind::Neutral };
                let new = button(says, look.palette).kind(kind).size(ButtonSize::Small).on_press(msg);
                match icon {
                    Some(name) => new.icon(crate::icons::glyph_handle(name)).view(),
                    None => new.view(),
                }
            };
            let says = mono(self.stage_status_caption(), TextStyle::Footnote, look)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .width(Length::Fill);
            let foot = widget::row::with_children(vec![
                container(says).width(Length::Fill).clip(true).into(),
                small("Loop", Some("repeat"), self.loop_mode, Msg::ToggleLoop),
                small("0.25× Slow-Mo", None, self.slow_mo, Msg::ToggleSlowMo),
                small("Replay", Some("play_fill"), false, Msg::Replay),
            ])
            .spacing(6)
            .align_y(Alignment::Center);
            let body = widget::column::with_children(vec![scene_bar, stage.into(), foot.into()]).spacing(10).width(Length::Fill);
            return card_flush(container(body).padding(12).width(Length::Fill), look);
        }

        let stage_edge = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.14)
        };
        let stage_frame = container(stage_canvas)
            .width(Length::Fill)
            .height(Length::Fixed(STAGE_H))
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    border: Border { radius: 12.0.into(), width: 1.0, color: stage_edge },
                    ..Default::default()
                }
            })));

        // Playback controls sit cleanly in the stage footer so tabs never crowd them.
        let loop_btn = widgets::toolbar_button("↻ Loop")
            .filled_if(self.loop_mode)
            .view(Some(Msg::ToggleLoop), look);
        let slow_btn = widgets::toolbar_button("0.25× Slow-Mo")
            .filled_if(self.slow_mo)
            .view(Some(Msg::ToggleSlowMo), look);
        let replay_btn = widgets::toolbar_button("▶ Replay")
            .filled()
            .view(Some(Msg::Replay), look);

        let caption_bg = look.content_bg;
        let caption_edge = look.card_edge;
        let caption = container(
            widget::row::with_children(vec![
                container(
                    widget::text(self.stage_status_caption())
                        .size(11.0)
                        .font(Font::MONOSPACE)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .width(Length::Fill)
                .clip(true)
                .into(),
                widget::row::with_children(vec![loop_btn, slow_btn, replay_btn])
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into(),
            ])
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([6, 10])
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(caption_bg)),
                border: Border { radius: RADIUS_TOOLBAR.into(), width: 1.0, color: caption_edge },
                ..Default::default()
            }
        })));

        let body = widget::column::with_children(vec![
            scene_bar,
            stage_frame.into(),
            caption.into(),
        ])
        .spacing(10)
        .width(Length::Fill);

        card_flush(container(body).padding(12).width(Length::Fill), look)
    }

    // -------------------------------------------------------------------------
    // 2. Home Up Preset Strip (5 clickable preset cards)
    // -------------------------------------------------------------------------
    fn preset_strip<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let cards: Vec<Element<'a, Msg>> = PresetId::ALL
            .iter()
            .map(|&preset| {
                let active = config_matches_preset(&self.cfg, preset);
                let accent = look.accent;
                let soft_fill = Color {
                    a: if look.dark { 0.22 } else { 0.12 },
                    ..accent
                };
                let rest_bg = if active { soft_fill } else { look.card_bg };
                let hover_bg = if active {
                    Color { a: if look.dark { 0.28 } else { 0.16 }, ..accent }
                } else {
                    look.control_bg
                };
                let border_c = if active { accent } else { look.card_edge };
                let hover_border = if active {
                    accent
                } else {
                    Color { a: 0.45, ..accent }
                };
                let border_w = if active { 1.5 } else { 1.0 };

                let mk = move |bg: Color, edge: Color| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(bg));
                    s.border_radius = 12.0.into();
                    s.border_width = border_w;
                    s.border_color = edge;
                    s
                };

                let mini_curve: Element<'a, Msg> = Canvas::new(MiniCurveCanvas {
                    pts: preset.icon_pts(),
                    color: if preset == PresetId::Reduced {
                        look.fg_subtle
                    } else {
                        accent
                    },
                })
                .width(Length::Fixed(46.0))
                .height(Length::Fixed(26.0))
                .into();

                if widgets::nevoa() {
                    let says = |s, style, strong, ink| {
                        widgets::styled::<Msg>(s, style, strong, ink)
                            .wrapping(Wrapping::None)
                            .align_x(Horizontal::Center)
                            .width(Length::Fill)
                            .into()
                    };
                    let inner = widget::column::with_children(vec![
                        container(mini_curve).center_x(Length::Fill).into(),
                        says(preset.label(), TextStyle::Readout, active, look.fg),
                        says(preset.meta(), TextStyle::Footnote, false, look.fg_subtle),
                    ])
                    .spacing(3)
                    .width(Length::Fill);
                    let plate = card_flush(container(inner).padding([9, 6]).width(Length::Fill), look);
                    let card = widgets::chosen(plate, active, tokens::now().group.radius, look);
                    return container(
                        widget::mouse_area(card).interaction(mouse::Interaction::Pointer).on_press(Msg::ApplyPreset(preset)),
                    )
                    .width(Length::FillPortion(1))
                    .into();
                }

                let inner = widget::column::with_children(vec![
                    container(mini_curve).center_x(Length::Fill).into(),
                    text::<Msg>(
                        preset.label(),
                        11.5,
                        look.fg,
                        if active { Weight::Semibold } else { Weight::Medium },
                    )
                    .align_x(cosmic::iced::alignment::Horizontal::Center)
                    .width(Length::Fill)
                    .into(),
                    text::<Msg>(preset.meta(), 10.5, look.fg_subtle, Weight::Normal)
                        .align_x(cosmic::iced::alignment::Horizontal::Center)
                        .width(Length::Fill)
                        .into(),
                ])
                .spacing(3)
                .align_x(Alignment::Center)
                .width(Length::Fill);

                widget::button::custom(container(inner).padding([9, 6]).width(Length::Fill))
                    .padding(0)
                    .width(Length::FillPortion(1))
                    .class(cosmic::style::Button::Custom {
                        active: Box::new(move |_, _| mk(rest_bg, border_c)),
                        disabled: Box::new(move |_| mk(rest_bg, border_c)),
                        hovered: Box::new(move |_, _| mk(hover_bg, hover_border)),
                        pressed: Box::new(move |_, _| mk(hover_bg, accent)),
                    })
                    .on_press(Msg::ApplyPreset(preset))
                    .into()
            })
            .collect();

        widget::column::with_children(vec![
            group_title("Motion Preset", look),
            widget::row::with_children(cards).spacing(8).width(Length::Fill).into(),
        ])
        .spacing(6)
        .width(Length::Fill)
        .into()
    }

    // -------------------------------------------------------------------------
    // 3. Global Controls Card
    // -------------------------------------------------------------------------
    fn global_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let speed_slider = slider(
            0.50..=1.60,
            self.cfg.global_speed,
            0.05,
            Msg::SetGlobalSpeed,
            Some(Msg::SliderReleased),
            look,
        );

        card(
            vec![
                switch_row(
                    "Enable compositor animations",
                    Some("Applies live to LumeOS windows, workspaces, and shell overlays".into()),
                    self.cfg.enabled,
                    Msg::SetEnabled,
                    look,
                ),
                slider_row(
                    "Global animation speed",
                    Some("Scales every duration proportionally (1.00× = calibrated)".into()),
                    format!("{:.2}×", self.cfg.global_speed),
                    speed_slider,
                    0.0,
                    look,
                ),
            ],
            look,
        )
    }

    // -------------------------------------------------------------------------
    // 4. Interactive Per-Scene Curve / Spring / Genie Editor Card
    // -------------------------------------------------------------------------
    fn tuning_section<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let editor_row: Element<'a, Msg> = match self.scene {
            Scene::Move => self.spring_editor(look),
            Scene::Genie => self.genie_editor(look),
            Scene::Open | Scene::Workspace | Scene::Popup => self.bezier_editor(look),
        };

        let card_body = container(editor_row).padding([14, 16]).width(Length::Fill);

        widget::column::with_children(vec![
            group_title(self.scene.tuning_heading(self.cfg.genie.style), look),
            card_flush(card_body, look),
        ])
        .spacing(6)
        .width(Length::Fill)
        .into()
    }

    // -------------------------------------------------------------------------
    // 5. Collapsible Generated Lua Inspector (collapsed by default)
    // -------------------------------------------------------------------------
    fn lua_disclosure_section<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let chevron = if self.show_lua { "⌄" } else { "›" };
        let header_left = widget::column::with_children(vec![
            text::<Msg>("Generated Hyprland Lua", 13.0, look.fg, Weight::Medium).into(),
            text::<Msg>(
                "~/.config/hypr/config/gui_overrides.lua · applied live",
                11.0,
                look.fg_subtle,
                Weight::Normal,
            )
            .into(),
        ])
        .spacing(1)
        .width(Length::Fill);

        let hover_bg = look.control_hover;
        let disclosure_btn = widget::button::custom(
            widget::row::with_children(vec![
                header_left.into(),
                text::<Msg>(
                    if self.show_lua { "Hide" } else { "Inspect" },
                    11.5,
                    look.fg_subtle,
                    Weight::Medium,
                )
                .wrapping(Wrapping::None)
                .into(),
                text::<Msg>(chevron, 14.0, look.fg_subtle, Weight::Medium)
                    .wrapping(Wrapping::None)
                    .into(),
            ])
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([10, 14])
        .width(Length::Fill)
        .class(cosmic::style::Button::Custom {
            active: Box::new(|_, _| widget::button::Style::new()),
            disabled: Box::new(|_| widget::button::Style::new()),
            hovered: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(hover_bg));
                s.border_radius = RADIUS_GROUP.into();
                s
            }),
            pressed: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(hover_bg));
                s.border_radius = RADIUS_GROUP.into();
                s
            }),
        })
        .on_press(Msg::ToggleLuaPreview);

        let copy_btn = text_button(if self.copied_lua { "Copied" } else { "Copy Lua" })
            .view(Some(Msg::CopyLua), look);

        let header = widget::row::with_children(vec![
            container(disclosure_btn).width(Length::Fill).into(),
            container(copy_btn).padding([0, 12, 0, 4]).into(),
        ])
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let mut col = widget::column::with_capacity(3).push(header);

        if self.show_lua {
            let code_bg = if look.dark {
                Color::from_rgb8(0x0E, 0x12, 0x1B)
            } else {
                Color::from_rgb8(0x16, 0x1B, 0x26)
            };
            let code_fg = Color::from_rgb8(0xD8, 0xE1, 0xF0);
            let code_scroll = widget::scrollable(
                container(
                    widget::text(self.cfg.to_lua())
                        .size(11.0)
                        .font(Font::MONOSPACE)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(code_fg)),
                )
                .padding([12, 14]),
            )
            .direction(Direction::Horizontal(Scrollbar::new().width(5).scroller_width(5)))
            .width(Length::Fill);

            let code_box = container(code_scroll)
                .width(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(code_bg)),
                        border: Border {
                            radius: Radius {
                                top_left: 0.0,
                                top_right: 0.0,
                                bottom_right: RADIUS_GROUP,
                                bottom_left: RADIUS_GROUP,
                            },
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                })));

            col = col.push(widgets::fill(look.row_divider, Length::Fill, 1)).push(code_box);
        }

        widget::column::with_children(vec![
            group_title("Advanced", look),
            card_flush(col.width(Length::Fill), look),
        ])
        .spacing(6)
        .width(Length::Fill)
        .into()
    }

    fn plot_well<'a>(canvas: Element<'a, Msg>, caption: String, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            // In large text it is wider than the plot: it goes on below.
            let caption = mono(caption, TextStyle::Footnote, look)
                .wrapping(Wrapping::WordOrGlyph)
                .align_x(Horizontal::Center)
                .width(Length::Fill);
            let inside = widget::column::with_children(vec![canvas, caption.into()])
                .spacing(6)
                .align_x(Alignment::Center)
                .width(Length::Fixed(PLOT_SIZE));
            let edge = Border { radius: tokens::now().control.radius.into(), ..Default::default() };
            return widgets::plain(inside, look.palette.control.fill, edge).padding(8).into();
        }
        let well_bg = look.content_bg;
        let well_edge = look.card_edge;
        container(
            widget::column::with_children(vec![
                canvas,
                widget::text(caption)
                    .size(10.0)
                    .font(Font::MONOSPACE)
                    .wrapping(Wrapping::None)
                    .align_x(Horizontal::Center)
                    .width(Length::Fill)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(6)
            .align_x(Alignment::Center)
            .width(Length::Fixed(PLOT_SIZE)),
        )
        .padding(8)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(well_bg)),
                border: Border { radius: 12.0.into(), width: 1.0, color: well_edge },
                ..Default::default()
            }
        })))
        .into()
    }

    fn bezier_editor<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let anim = self.active_bezier();
        let [x1, y1, x2, y2] = anim.pts;

        let plot: Element<'a, Msg> = Canvas::new(BezierPlotCanvas {
            pts: anim.pts,
            run: self.run,
            accent: look.accent,
            dark: look.dark,
        })
        .width(Length::Fixed(PLOT_SIZE))
        .height(Length::Fixed(PLOT_SIZE))
        .into();

        let left = Self::plot_well(
            plot,
            format!("bezier({x1:.2}, {y1:.2}, {x2:.2}, {y2:.2})"),
            look,
        );

        let selected_style = STYLES.iter().position(|&s| s == anim.style);
        let style_hint = if hypr::is_lume_comp() {
            "Transition style for this window effect"
        } else {
            "Hyprland leaf style for this transition"
        };
        let styles = if by_effect() {
            widgets::select(EFFECT_NAMES, Some(effect_of(&anim.style)), Msg::SetStyle, look)
        } else {
            widgets::select(STYLES, selected_style, Msg::SetStyle, look)
        };
        let style_row = mini_dropdown_row(
            "Animation style",
            style_hint,
            styles,
            look,
        );

        let dur_slider = slider(
            60.0..=420.0,
            anim.dur_ms as f32,
            10.0,
            Msg::SetDurMs,
            Some(Msg::SliderReleased),
            look,
        );
        let dur_row = mini_slider_row(
            "Duration",
            "Target completion time",
            format!("{} ms", anim.dur_ms),
            dur_slider,
            look,
        );

        let selected_curve = CURVE_PRESETS.iter().position(|&(n, _)| n == anim.curve_name);
        let template_row = mini_dropdown_row(
            "Curve template",
            "Drag handles on the graph to fine-tune",
            widgets::select(&self.curve_names, selected_curve, Msg::SetCurveTemplate, look),
            look,
        );

        let footer = widget::row::with_children(vec![
            text::<Msg>(
                "Drag blue P1 & violet P2 handles (supports overshoot > 1.0)",
                11.0,
                look.fg_subtle,
                Weight::Normal,
            )
            .width(Length::Fill)
            .into(),
            small_button("Test", Some(Msg::Replay), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let right = widget::column::with_children(vec![
            style_row,
            dur_row,
            template_row,
            widgets::fill(look.row_divider, Length::Fill, 1),
            footer.into(),
        ])
        .spacing(10)
        .width(Length::Fill);

        widget::row::with_children(vec![left, right.into()])
            .spacing(16)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
    }

    fn spring_editor<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let (k, c, zeta, wn) = self.cfg.spring.solve();

        let plot: Element<'a, Msg> = Canvas::new(SpringPlotCanvas {
            settle_ms: self.cfg.spring.settle_ms,
            k,
            c,
            run: self.run,
            accent: look.accent,
            dark: look.dark,
        })
        .width(Length::Fixed(PLOT_SIZE))
        .height(Length::Fixed(PLOT_SIZE))
        .into();

        let left = Self::plot_well(plot, format!("stiffness {k} · damping {c}"), look);

        let settle_slider = slider(
            100.0..=360.0,
            self.cfg.spring.settle_ms,
            10.0,
            Msg::SetSpringSettle,
            Some(Msg::SliderReleased),
            look,
        );
        let settle_row = mini_slider_row(
            "Settle duration",
            "How fast moved or retiled windows settle",
            format!("{:.0} ms", self.cfg.spring.settle_ms),
            settle_slider,
            look,
        );

        let bounce_slider = slider(
            0.0..=15.0,
            self.cfg.spring.bounce_pct,
            0.5,
            Msg::SetSpringBounce,
            Some(Msg::SliderReleased),
            look,
        );
        let bounce_row = mini_slider_row(
            "Bounce (Overshoot)",
            "0% = critically damped · higher = playful",
            format!("{:.1}%", self.cfg.spring.bounce_pct),
            bounce_slider,
            look,
        );

        let physics_readout = widget::row::with_children(vec![
            widget::text(format!("k={k} · c={c} · ζ={zeta:.2} · ωn={wn:.1} rad/s"))
                .size(11.0)
                .font(Font::MONOSPACE)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .width(Length::Fill)
                .into(),
            small_button("Test Spring", Some(Msg::Replay), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let right = widget::column::with_children(vec![
            settle_row,
            bounce_row,
            widgets::fill(look.row_divider, Length::Fill, 1),
            physics_readout.into(),
        ])
        .spacing(12)
        .width(Length::Fill);

        widget::row::with_children(vec![left, right.into()])
            .spacing(16)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
    }

    fn genie_editor<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let g = &self.cfg.genie;

        let plot: Element<'a, Msg> = Canvas::new(GeniePlotCanvas {
            style: g.style,
            curve: g.curve,
            grid: g.grid,
            accent: look.accent,
            dark: look.dark,
        })
        .width(Length::Fixed(PLOT_SIZE))
        .height(Length::Fixed(PLOT_SIZE))
        .into();

        let plot_caption = if g.style.uses_mesh() && shown(Unread::GenieMesh) {
            if hypr::is_lume_comp() {
                format!("{} · grid {}×{}", g.style, g.grid, g.grid)
            } else {
                format!("lume_winanim · {} {}×{}", g.style, g.grid, g.grid)
            }
        } else {
            format!("{} · {} ms", g.style, g.duration_ms)
        };
        let left = Self::plot_well(plot, plot_caption, look);

        let style_picker = widgets::segmented_control(
            &[
                (MinimizeStyle::Genie, "Genie"),
                (MinimizeStyle::Scale, "Scale"),
                (MinimizeStyle::Suck, "Suck"),
                (MinimizeStyle::Slide, "Slide"),
                (MinimizeStyle::Fade, "Fade"),
            ],
            g.style,
            Msg::SetMinimizeStyle,
            true,
            look,
        );
        let style_row: Element<'a, Msg> = widget::column::with_children(vec![
            mini_title("Minimize effect", g.style.description(), look).into(),
            style_picker,
        ])
        .spacing(6)
        .width(Length::Fill)
        .into();

        let dur_slider = slider(
            140.0..=460.0,
            g.duration_ms as f32,
            10.0,
            Msg::SetGenieDur,
            Some(Msg::SliderReleased),
            look,
        );
        let dur_row = mini_slider_row(
            "Duration",
            "Time to minimize into or restore from the Dock",
            format!("{} ms", g.duration_ms),
            dur_slider,
            look,
        );

        let mut controls: Vec<Element<'a, Msg>> = vec![style_row, dur_row];

        if g.style.uses_mesh() {
            let curve_slider = slider(
                0.30..=1.30,
                g.curve,
                0.05,
                Msg::SetGenieCurve,
                Some(Msg::SliderReleased),
                look,
            );
            let (curve_title, curve_hint) = match g.style {
                MinimizeStyle::Suck => ("Pull curvature", "Asymmetric pull bend strength (default 0.90)"),
                _ => ("Funnel curvature", "S-curve pinch strength (default 0.90)"),
            };
            let curve_row = mini_slider_row(
                curve_title,
                curve_hint,
                format!("{:.2}", g.curve),
                curve_slider,
                look,
            );

            let selected_grid = GENIE_GRID_VALUES.iter().position(|&v| v == g.grid).or(Some(1));
            let grid_row = mini_dropdown_row(
                "Mesh subdivision",
                "Higher = smoother warp on 4K displays",
                widgets::select(GENIE_GRID_LABELS, selected_grid, Msg::SetGenieGrid, look),
                look,
            );

            controls.push(curve_row);
            if shown(Unread::GenieMesh) {
                controls.push(grid_row);
            }
        }

        let footer = widget::row::with_children(vec![
            text::<Msg>(
                if hypr::is_lume_comp() {
                    "Applied live to LumeOS window minimize and restore"
                } else {
                    "Applied live to window minimize and restore"
                },
                11.0,
                look.fg_subtle,
                Weight::Normal,
            )
            .width(Length::Fill)
            .into(),
            small_button("Test Effect", Some(Msg::Replay), look),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        controls.push(widgets::fill(look.row_divider, Length::Fill, 1));
        controls.push(footer.into());

        let right = widget::column::with_children(controls)
            .spacing(10)
            .width(Length::Fill);

        widget::row::with_children(vec![left, right.into()])
            .spacing(16)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
    }
}

// =============================================================================
// Compact Editor Row Helpers
// =============================================================================

/// Figures and formulas under a drawing.
fn mono<'a>(s: String, style: TextStyle, look: &Look) -> widget::Text<'a, cosmic::Theme> {
    lume_ui::text::mono(s, style).wrapping(Wrapping::None).class(cosmic::style::Text::Color(look.fg_subtle))
}

/// A compact row's title and what it is for.
fn mini_title<'a>(title: &'a str, hint: &'a str, look: &Look) -> widget::Column<'a, Msg, cosmic::Theme> {
    let (title, hint) = if widgets::nevoa() {
        (
            widgets::styled::<Msg>(title, TextStyle::Row, false, look.fg),
            widgets::styled::<Msg>(hint, TextStyle::Subheadline, false, look.fg_subtle),
        )
    } else {
        (text::<Msg>(title, 12.5, look.fg, Weight::Medium), text::<Msg>(hint, 11.0, look.fg_subtle, Weight::Normal))
    };
    widget::column::with_children(vec![title.into(), hint.into()]).spacing(1).width(Length::Fill)
}

fn mini_dropdown_row<'a>(
    title: &'a str,
    hint: &'a str,
    control: Element<'a, Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    widget::row::with_children(vec![mini_title(title, hint, look).into(), lume_ui::told::of(|| title.into(), control)])
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
}

fn mini_slider_row<'a>(
    title: &'a str,
    hint: &'a str,
    value: String,
    slider_el: Element<'a, Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    let value = if widgets::nevoa() {
        // As large as the text size of the settings asks.
        mono(value, TextStyle::Callout, look)
    } else {
        widget::text(value).size(12.0).font(Font::MONOSPACE).class(cosmic::style::Text::Color(look.fg_subtle))
    };
    let header = widget::row::with_children(vec![mini_title(title, hint, look).into(), value.into()])
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    widget::column::with_children(vec![header.into(), lume_ui::told::of(|| title.into(), slider_el)])
        .spacing(5)
        .width(Length::Fill)
        .into()
}

// =============================================================================
// Coordinate Helpers for 176×176 Graph Canvases
// =============================================================================

const PLOT_PAD: f32 = 16.0;

fn graph_to_px(x: f32, y: f32, size: Size) -> Point {
    let w = (size.width - 2.0 * PLOT_PAD).max(1.0);
    let h = (size.height - 2.0 * PLOT_PAD).max(1.0);
    let px = PLOT_PAD + x * w;
    // y in [-0.25, 1.35] (span 1.60) mapped top-to-bottom
    let py = PLOT_PAD + ((1.35 - y) / 1.60) * h;
    Point::new(px, py)
}

fn px_to_graph(p: Point, bounds: Rectangle) -> (f32, f32) {
    let w = (bounds.width - 2.0 * PLOT_PAD).max(1.0);
    let h = (bounds.height - 2.0 * PLOT_PAD).max(1.0);
    let lx = p.x - bounds.x;
    let ly = p.y - bounds.y;
    let x = ((lx - PLOT_PAD) / w).clamp(0.0, 1.0);
    let y = (1.35 - ((ly - PLOT_PAD) / h) * 1.60).clamp(-0.25, 1.35);
    (x, y)
}

fn draw_unit_grid(frame: &mut Frame<cosmic::Renderer>, size: Size, dark: bool) {
    let p00 = graph_to_px(0.0, 0.0, size);
    let p11 = graph_to_px(1.0, 1.0, size);
    let box_w = (p11.x - p00.x).max(1.0);
    let box_h = (p00.y - p11.y).max(1.0);

    // Subtle shaded [0..1] square
    let box_fill = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.035)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.035)
    };
    frame.fill_rectangle(Point::new(p00.x, p11.y), Size::new(box_w, box_h), box_fill);

    // 4×4 grid lines inside [0..1]
    let grid_c = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let grid_stroke = Stroke::default().with_color(grid_c).with_width(1.0);
    for i in 0..=4 {
        let f = i as f32 * 0.25;
        let gx = graph_to_px(f, 0.0, size).x;
        let gy = graph_to_px(0.0, f, size).y;
        frame.stroke(&Path::line(Point::new(gx, p11.y), Point::new(gx, p00.y)), grid_stroke);
        frame.stroke(&Path::line(Point::new(p00.x, gy), Point::new(p11.x, gy)), grid_stroke);
    }

    // Dashed target / overshoot reference line at y = 1.0
    let dash_c = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.24)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.22)
    };
    let dash_stroke = Stroke {
        line_dash: LineDash { segments: &[4.0, 4.0], offset: 0 },
        ..Stroke::default().with_color(dash_c).with_width(1.1)
    };
    frame.stroke(&Path::line(Point::new(p00.x, p11.y), Point::new(p11.x, p11.y)), dash_stroke);
}

fn draw_progress_dot(frame: &mut Frame<cosmic::Renderer>, center: Point) {
    let orange = Color::from_rgb8(0xFF, 0x9F, 0x0A);
    frame.fill(&Path::circle(center, 4.5), orange);
    frame.stroke(
        &Path::circle(center, 4.5),
        Stroke::default().with_color(Color::WHITE).with_width(1.6),
    );
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    Path::rounded_rectangle(Point::new(x, y), Size::new(w.max(0.5), h.max(0.5)), Radius::from(r))
}

fn rounded_rect_radii(x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) -> Path {
    let max_r = (w * 0.5).min(h * 0.5).max(0.0);
    Path::rounded_rectangle(
        Point::new(x, y),
        Size::new(w.max(0.5), h.max(0.5)),
        Radius {
            top_left: tl.clamp(0.0, max_r),
            top_right: tr.clamp(0.0, max_r),
            bottom_right: br.clamp(0.0, max_r),
            bottom_left: bl.clamp(0.0, max_r),
        },
    )
}

// =============================================================================
// Canvas 1: Live Desktop Preview Stage (height 210 px)
// =============================================================================

/// The new look's window on the stage, which is over the user's own desktop
/// ([`mini::desktop`]).
#[derive(Clone, Copy, PartialEq)]
struct Sheet {
    body: Color,
    /// Its hairline, all around it.
    edge: Color,
    ink: Color,
    /// Of the window's buttons: the dot and its sign.
    signs: (Color, Color),
    /// What stands for a line of words.
    line: Color,
    radius: f32,
}

impl Sheet {
    fn of(look: &Look) -> Sheet {
        let (p, set) = (&look.palette, tokens::now());
        Sheet {
            body: p.sheet.solid,
            edge: p.sheet.line,
            ink: look.fg,
            signs: mini::signs(look, true),
            line: p.control.fill_2,
            radius: set.sheet.radius * STAGE_K,
        }
    }
}

/// The stage's scale: it is a screen this wide, on a page this wide.
const STAGE_SCREEN: f32 = 1500.0;
const STAGE_K: f32 = widgets::PAGE_MAX_W / STAGE_SCREEN;

#[derive(Clone, PartialEq)]
struct StageCanvas {
    /// `None`: today's stage, which draws a desktop of its own.
    sheet: Option<Sheet>,
    scene: Scene,
    enabled: bool,
    /// Where the playback is: set at drawing from the canvas's playhead.
    t: f32,
    run: Run,
    dir: bool,
    dark: bool,
    accent: Color,
    bezier_pts: [f32; 4],
    bezier_style: String,
    spring_settle_ms: f32,
    spring_solve: (u32, u32, f32, f32),
    minimize_style: MinimizeStyle,
    genie_curve: f32,
    genie_grid: u32,
}

impl StageCanvas {
    fn draw_wallpaper(&self, frame: &mut Frame<cosmic::Renderer>, w: f32, h: f32) {
        let grad = if self.dark {
            Linear::new(Point::new(0.0, 0.0), Point::new(w, h))
                .add_stop(0.0, Color::from_rgb8(0x0D, 0x1D, 0x2D))
                .add_stop(0.42, Color::from_rgb8(0x19, 0x37, 0x50))
                .add_stop(0.74, Color::from_rgb8(0x23, 0x4D, 0x64))
                .add_stop(1.0, Color::from_rgb8(0x3C, 0x46, 0x58))
        } else {
            Linear::new(Point::new(0.0, 0.0), Point::new(w, h))
                .add_stop(0.0, Color::from_rgb8(0x21, 0x52, 0x73))
                .add_stop(0.38, Color::from_rgb8(0x3B, 0x7D, 0xA1))
                .add_stop(0.68, Color::from_rgb8(0x63, 0xA4, 0xB8))
                .add_stop(1.0, Color::from_rgb8(0xD7, 0xC7, 0xA9))
        };
        frame.fill(&rounded_rect(0.0, 0.0, w, h, 11.0), Fill::from(Gradient::Linear(grad)));
    }

    fn draw_chrome(&self, frame: &mut Frame<cosmic::Renderer>, w: f32, h: f32, active_ws: usize) {
        // Topbar
        let bar_h = 22.0_f32;
        frame.fill_rectangle(
            Point::ORIGIN,
            Size::new(w, bar_h),
            Color::from_rgba(0.08, 0.095, 0.135, 0.48),
        );

        // Workspace indicator dots (left)
        let mut wx = 12.0_f32;
        for i in 0..3 {
            let dot_w = if i == active_ws { 14.0 } else { 6.0 };
            let col = if i == active_ws {
                Color::WHITE
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.38)
            };
            frame.fill(&rounded_rect(wx, 8.0, dot_w, 6.0, 3.0), col);
            wx += dot_w + 5.0;
        }

        // Dynamic Island pill (center)
        let pill_w = 92.0_f32;
        let pill_h = 15.0_f32;
        let pill_x = (w - pill_w) * 0.5;
        let pill_y = (bar_h - pill_h) * 0.5;
        frame.fill(
            &rounded_rect(pill_x, pill_y, pill_w, pill_h, pill_h * 0.5),
            Color::from_rgba8(12, 15, 22, 0.90),
        );
        frame.stroke(
            &rounded_rect(pill_x, pill_y, pill_w, pill_h, pill_h * 0.5),
            Stroke::default().with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.14)).with_width(0.8),
        );
        // Emerald live dot inside Island
        frame.fill(&Path::circle(Point::new(pill_x + pill_w - 10.0, bar_h * 0.5), 2.4), Color::from_rgb8(0x34, 0xD3, 0x99));
        frame.fill_text(canvas::Text {
            content: "✦ LumeOS".to_string(),
            position: Point::new(pill_x + 10.0, pill_y + 2.0),
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.90),
            size: Pixels(8.5),
            font: widgets::font(Weight::Semibold),
            ..canvas::Text::default()
        });

        // Right-side subtle status pills
        frame.fill(
            &rounded_rect(w - 34.0, 8.0, 10.0, 6.0, 3.0),
            Color::from_rgba(1.0, 1.0, 1.0, 0.45),
        );
        frame.fill(
            &rounded_rect(w - 20.0, 8.0, 10.0, 6.0, 3.0),
            Color::from_rgba(1.0, 1.0, 1.0, 0.65),
        );

        // Floating Dock (bottom)
        let dock_w = 166.0_f32;
        let dock_h = 28.0_f32;
        let dock_x = (w - dock_w) * 0.5;
        let dock_y = h - dock_h - 7.0;
        let dock_bg = if self.dark {
            Color::from_rgba(0.11, 0.13, 0.18, 0.72)
        } else {
            Color::from_rgba(0.96, 0.975, 1.0, 0.62)
        };
        frame.fill(&rounded_rect(dock_x, dock_y, dock_w, dock_h, 10.0), dock_bg);
        frame.stroke(
            &rounded_rect(dock_x, dock_y, dock_w, dock_h, 10.0),
            Stroke::default().with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.24)).with_width(0.8),
        );

        let icon_colors = [
            Color::from_rgb8(0x22, 0xC5, 0x5E),
            Color::from_rgb8(0x2F, 0x7C, 0xF6),
            Color::from_rgb8(0x5E, 0x5C, 0xE6),
            Color::from_rgb8(0xF5, 0x9E, 0x0B),
            Color::from_rgb8(0xEC, 0x48, 0x99),
            Color::from_rgb8(0x14, 0xB8, 0xA6),
        ];
        for (i, &col) in icon_colors.iter().enumerate() {
            let ix = dock_x + 10.0 + i as f32 * 25.5;
            let iy = dock_y + 5.0;
            frame.fill(&rounded_rect(ix, iy, 18.0, 18.0, 5.5), col);
        }
    }

    fn draw_window(
        &self,
        frame: &mut Frame<cosmic::Renderer>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        alpha: f32,
        title: &str,
        is_popup: bool,
    ) {
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.01 || w <= 4.0 || h <= 4.0 {
            return;
        }
        if let Some(sheet) = self.sheet {
            return self.draw_sheet(frame, sheet, Rectangle { x, y, width: w, height: h }, a, is_popup);
        }
        let r = if is_popup { 12.0 } else { 10.0 };

        // Soft drop shadow
        frame.fill(
            &rounded_rect(x + 1.0, y + 5.0, w, h, r),
            Color::from_rgba(0.0, 0.0, 0.0, 0.24 * a),
        );

        // Window body
        let body_bg = if self.dark {
            Color::from_rgba8(30, 33, 43, 0.96 * a)
        } else {
            Color::from_rgba8(248, 250, 253, 0.97 * a)
        };
        let border_c = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.16 * a)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.16 * a)
        };
        frame.fill(&rounded_rect(x, y, w, h, r), body_bg);
        frame.stroke(&rounded_rect(x, y, w, h, r), Stroke::default().with_color(border_c).with_width(1.0));

        if is_popup {
            // Mini Control Center card layout
            let fg = if self.dark {
                Color::from_rgba(0.96, 0.97, 0.99, a)
            } else {
                Color::from_rgba(0.08, 0.09, 0.12, a)
            };
            frame.fill_text(canvas::Text {
                content: title.to_string(),
                position: Point::new(x + 10.0, y + 8.0),
                color: fg,
                size: Pixels(9.5),
                font: widgets::font(Weight::Semibold),
                ..canvas::Text::default()
            });
            let tile_w = ((w - 26.0) * 0.5).max(10.0);
            let tile_h = 26.0_f32.min((h - 36.0) * 0.45).max(8.0);
            let active_tile = Color { a: 0.90 * a, ..self.accent };
            let muted_tile = if self.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10 * a)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.08 * a)
            };
            frame.fill(&rounded_rect(x + 10.0, y + 25.0, tile_w, tile_h, 7.0), active_tile);
            frame.fill(&rounded_rect(x + 16.0 + tile_w, y + 25.0, tile_w, tile_h, 7.0), muted_tile);
            let bar_y = y + 25.0 + tile_h + 9.0;
            if bar_y + 12.0 < y + h {
                frame.fill(&rounded_rect(x + 10.0, bar_y, w - 20.0, 9.0, 4.5), muted_tile);
                frame.fill(&rounded_rect(x + 10.0, bar_y, (w - 20.0) * 0.68, 9.0, 4.5), active_tile);
            }
            let bar2_y = bar_y + 16.0;
            if bar2_y + 12.0 < y + h {
                frame.fill(&rounded_rect(x + 10.0, bar2_y, w - 20.0, 9.0, 4.5), muted_tile);
                frame.fill(&rounded_rect(x + 10.0, bar2_y, (w - 20.0) * 0.45, 9.0, 4.5), active_tile);
            }
            return;
        }

        // Window header strip
        let hdr_h = 20.0_f32.min(h * 0.35);
        let hdr_bg = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.06 * a)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.045 * a)
        };
        frame.fill(&rounded_rect_radii(x, y, w, hdr_h, r, r, 0.0, 0.0), hdr_bg);

        // Muted LumeOS traffic lights
        let lights = [
            Color::from_rgba8(0xF1, 0x8A, 0x7D, a),
            Color::from_rgba8(0xF2, 0xC9, 0x7D, a),
            Color::from_rgba8(0x8A, 0x86, 0xC8, a),
        ];
        for (i, &c) in lights.iter().enumerate() {
            frame.fill(&Path::circle(Point::new(x + 11.0 + i as f32 * 9.5, y + hdr_h * 0.5), 3.0), c);
        }

        // Title
        let title_c = if self.dark {
            Color::from_rgba(0.96, 0.97, 0.99, a)
        } else {
            Color::from_rgba(0.08, 0.09, 0.12, a)
        };
        frame.fill_text(canvas::Text {
            content: title.to_string(),
            position: Point::new(x + 42.0, y + 4.5),
            color: title_c,
            size: Pixels(9.0),
            font: widgets::font(Weight::Semibold),
            ..canvas::Text::default()
        });

        // Skeleton content bars
        let bar_c = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10 * a)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.085 * a)
        };
        let accent_bar = Color { a: 0.25 * a, ..self.accent };
        if h > 42.0 {
            frame.fill(&rounded_rect(x + 12.0, y + hdr_h + 10.0, (w - 24.0) * 0.62, 7.0, 3.5), bar_c);
        }
        if h > 58.0 {
            frame.fill(&rounded_rect(x + 12.0, y + hdr_h + 23.0, (w - 24.0) * 0.84, 6.0, 3.0), bar_c);
        }
        if h > 72.0 {
            frame.fill(&rounded_rect(x + 12.0, y + hdr_h + 35.0, (w - 24.0) * 0.48, 6.0, 3.0), bar_c);
        }
        if h > 96.0 {
            frame.fill(&rounded_rect(x + 12.0, y + hdr_h + 48.0, (w - 24.0) * 0.72, 22.0, 6.0), accent_bar);
        }
    }
}

impl StageCanvas {
    /// A window of the new look, or the Control Center, words as bars.
    fn draw_sheet(&self, frame: &mut Frame<cosmic::Renderer>, sheet: Sheet, at: Rectangle, alpha: f32, is_popup: bool) {
        let Rectangle { x, y, width: w, height: h } = at;
        let of = |c: Color| Color { a: c.a * alpha, ..c };
        let radius = sheet.radius.min(w / 2.0).min(h / 2.0);
        frame.fill(&rounded_rect(x, y, w, h, radius), of(sheet.body));
        let around = rounded_rect(x - 0.5, y - 0.5, w + 1.0, h + 1.0, radius + 0.5);
        frame.stroke(&around, Stroke::default().with_color(of(sheet.edge)).with_width(1.0));
        // At what is left of its size when it shrinks, each as far in.
        let k = (h / 110.0).min(1.0);
        let mut bar = |left: f32, top: f32, share: f32, tall: f32, color: Color| {
            let (tall, wide) = (tall * k, (w - 24.0 * k) * share);
            if (top * k + tall) < h && wide > tall {
                frame.fill(&rounded_rect(x + left * k, y + top * k, wide, tall, tall / 2.0), of(color));
            }
        };
        if is_popup {
            bar(12.0, 12.0, 0.4, 5.0, sheet.ink);
            bar(12.0, 26.0, 0.47, 26.0, self.accent);
            bar(w / k * 0.5 + 2.0, 26.0, 0.47, 26.0, sheet.line);
            for (top, share) in [(64.0, 0.68), (82.0, 0.45)] {
                bar(12.0, top, 1.0, 9.0, sheet.line);
                bar(12.0, top, share, 9.0, self.accent);
            }
            return;
        }
        bar(12.0, 10.0, 0.24, 5.0, sheet.ink);
        for (top, share) in [(30.0, 0.62), (43.0, 0.84), (56.0, 0.48), (69.0, 0.72)] {
            bar(12.0, top, share, 6.0, sheet.line);
        }
        mini::window_signs(frame, x + w - 8.0 * k, y + 12.5 * k, 11.0 * k, (of(sheet.signs.0), of(sheet.signs.1)));
    }

    /// A strip of the window the Genie bends: of its bar, or of its page (one
    /// ground in the new look).
    fn strip(&self, is_header: bool) -> Color {
        match (self.sheet, is_header, self.dark) {
            (Some(sheet), ..) => sheet.body,
            (None, true, true) => Color::from_rgba8(54, 62, 80, 0.96),
            (None, true, false) => Color::from_rgba8(230, 236, 246, 0.97),
            (None, false, true) => Color::from_rgba8(30, 33, 43, 0.95),
            (None, false, false) => Color::from_rgba8(248, 250, 253, 0.96),
        }
    }
}

/// The stage's playhead, and its two layers: the desktop behind (kept until
/// the look or the workspace shown changes) and what moves over it (kept
/// while the playback is at rest).
#[derive(Default)]
struct StageState {
    head: Playhead,
    back: Drawn<(bool, Color, usize)>,
    front: Drawn<StageCanvas>,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for StageCanvas {
    type State = StageState;

    fn update(&self, state: &mut StageState, event: &Event, _bounds: Rectangle, _cursor: mouse::Cursor) -> Option<Action<Msg>> {
        let more = state.head.update(self.run, event);
        if state.head.ended(self.run) {
            return Some(Action::publish(Msg::Ended(self.run.id)));
        }
        more.then(Action::request_redraw)
    }

    fn draw(
        &self,
        state: &StageState,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let w = bounds.width;
        let h = bounds.height;
        if w <= 4.0 || h <= 4.0 {
            return Vec::new();
        }
        let now = StageCanvas { t: state.head.t(self.run), run: Run::REST, ..self.clone() };
        if now.sheet.is_some() {
            return vec![state.front.draw(renderer, bounds.size(), now.clone(), |frame| now.draw_moving(frame, w, h))];
        }
        let active_ws = if now.scene == Scene::Workspace && now.t > 0.5 { 1 } else { 0 };
        let back = state.back.draw(renderer, bounds.size(), (now.dark, now.accent, active_ws), |frame| {
            now.draw_wallpaper(frame, w, h);
            now.draw_chrome(frame, w, h, active_ws);
        });
        let front = state.front.draw(renderer, bounds.size(), now.clone(), |frame| now.draw_moving(frame, w, h));
        vec![back, front]
    }
}

impl StageCanvas {
    /// What moves on the stage at `self.t`.
    fn draw_moving(&self, frame: &mut Frame<cosmic::Renderer>, w: f32, h: f32) {
        let raw_t = if self.enabled { self.t } else { 1.0 };

        match self.scene {
            Scene::Open => {
                let p = if self.enabled { cubic_bezier(self.bezier_pts, raw_t) } else { 1.0 };
                let base_w = (w * 0.38).clamp(160.0, 236.0);
                let base_h = 112.0_f32;
                let mut sc = 1.0_f32;
                let mut dy = 0.0_f32;
                let mut alpha = (raw_t * 2.4).clamp(0.0, 1.0);

                if self.bezier_style.starts_with("popin") {
                    let start_sc = if self.bezier_style.contains("92") { 0.92 } else { 0.85 };
                    sc = start_sc + (1.0 - start_sc) * p;
                } else if self.bezier_style.starts_with("slidefade") {
                    dy = (1.0 - p) * 28.0;
                    alpha = raw_t.clamp(0.0, 1.0);
                } else if self.bezier_style.starts_with("slide") {
                    dy = (1.0 - p) * 48.0;
                    alpha = 1.0;
                } else if self.bezier_style == "fade" {
                    alpha = p.clamp(0.0, 1.0);
                } else if self.bezier_style == "gnomed" {
                    sc = 0.65 + 0.35 * p;
                    dy = (1.0 - p) * 20.0;
                }

                let ww = base_w * sc;
                let wh = base_h * sc;
                let wx = (w - ww) * 0.5;
                let wy = (h - wh) * 0.5 - 6.0 + dy;
                self.draw_window(frame, wx, wy, ww, wh, alpha, "Files — Home", false);
            }
            Scene::Move => {
                let (k, c, _, _) = self.spring_solve;
                let total_sec = ((self.spring_settle_ms / 1000.0) * 1.45).max(0.25);
                let p = if self.enabled { eval_spring(raw_t * total_sec, k, c) } else { 1.0 };
                let win_w = (w * 0.36).clamp(150.0, 215.0);
                let win_h = 110.0_f32;
                let left_x = (w * 0.10).max(24.0);
                let right_x = (w - win_w - left_x).max(left_x + 40.0);
                let (from_x, to_x) = if self.dir { (left_x, right_x) } else { (right_x, left_x) };
                let x = from_x + (to_x - from_x) * p;
                self.draw_window(frame, x, 42.0, win_w, win_h, 1.0, "Terminal — lume-term", false);
            }
            Scene::Genie => {
                // Alternates minimize into Dock icon #4 and restore back out.
                let p = if self.dir { raw_t } else { 1.0 - raw_t };
                let win_w = (w * 0.36).clamp(156.0, 224.0);
                let win_h = 110.0_f32;
                let win_x = (w - win_w) * 0.5;
                let win_y = 36.0_f32;
                // Dock icon #4 center
                let dock_x = w * 0.5 + 14.0;
                let dock_y = h - 20.0;

                match self.minimize_style {
                    // Not bent yet, or no longer: the window there is in every
                    // scene. The strips are only for the bend.
                    MinimizeStyle::Genie | MinimizeStyle::Suck if self.sheet.is_some() && p <= 0.0 => {
                        self.draw_window(frame, win_x, win_y, win_w, win_h, 1.0, "", false);
                    }
                    MinimizeStyle::Genie => {
                        let strips = self.genie_grid.clamp(12, 32) as usize;
                        let curve = self.genie_curve.max(0.15);

                        let eval_edge = |u: f32| -> (f32, f32, f32) {
                            let slide = (p * 1.35 - (1.0 - u) * 0.35).clamp(0.0, 1.0);
                            let pinch = slide.powf(1.3 * curve);
                            let y = win_y + u * win_h + (dock_y - (win_y + u * win_h)) * (slide * slide);
                            let xl = win_x + (dock_x - 9.0 - win_x) * pinch;
                            let xr = (win_x + win_w) + (dock_x + 9.0 - (win_x + win_w)) * pinch;
                            (xl, xr, y)
                        };

                        for i in 0..strips {
                            let u0 = i as f32 / strips as f32;
                            let u1 = (i + 1) as f32 / strips as f32;
                            let (xl0, xr0, y0) = eval_edge(u0);
                            let (xl1, xr1, y1) = eval_edge(u1);
                            if (y1 - y0).abs() < 0.2 && (xr0 - xl0).abs() < 2.0 {
                                continue;
                            }
                            let strip_path = Path::new(|b| {
                                b.move_to(Point::new(xl0, y0));
                                b.line_to(Point::new(xr0, y0));
                                b.line_to(Point::new(xr1, y1 + 0.5));
                                b.line_to(Point::new(xl1, y1 + 0.5));
                                b.close();
                            });
                            let is_header = i * 5 < strips;
                            frame.fill(&strip_path, self.strip(is_header));
                        }
                    }
                    MinimizeStyle::Scale => {
                        // Proportional uniform shrink + smooth glide into the Dock target.
                        let e = p * p * (3.0 - 2.0 * p);
                        let sc = 1.0 + (0.10 - 1.0) * e;
                        let cur_w = win_w * sc;
                        let cur_h = win_h * sc;
                        let start_cx = win_x + win_w * 0.5;
                        let start_cy = win_y + win_h * 0.5;
                        let cx = start_cx + (dock_x - start_cx) * e;
                        let cy = start_cy + (dock_y - start_cy) * e;
                        let alpha = 1.0 - ((e - 0.72) / 0.28).clamp(0.0, 1.0);
                        self.draw_window(
                            frame,
                            cx - cur_w * 0.5,
                            cy - cur_h * 0.5,
                            cur_w,
                            cur_h,
                            alpha,
                            "Notes — Scale",
                            false,
                        );
                    }
                    MinimizeStyle::Suck => {
                        // Asymmetric corner-led pull straight into the Dock target.
                        let strips = self.genie_grid.clamp(12, 32) as usize;
                        let curve = self.genie_curve.max(0.15);

                        let eval_corner = |u: f32, side: f32| -> Point {
                            // Bottom-right (closest to Dock icon #4) leads; top-left trails.
                            let lag = (1.0 - u) * 0.42 + (1.0 - side) * 0.28;
                            let local = (p * 1.70 - lag).clamp(0.0, 1.0);
                            let pull = local.powf(1.05 * curve);
                            let ox = win_x + side * win_w;
                            let oy = win_y + u * win_h;
                            let tx = dock_x + (side - 0.5) * 14.0 * (1.0 - pull);
                            let ty = dock_y;
                            let smooth = pull * pull * (3.0 - 2.0 * pull);
                            Point::new(ox + (tx - ox) * pull, oy + (ty - oy) * smooth)
                        };

                        for i in 0..strips {
                            let u0 = i as f32 / strips as f32;
                            let u1 = (i + 1) as f32 / strips as f32;
                            let pl0 = eval_corner(u0, 0.0);
                            let pr0 = eval_corner(u0, 1.0);
                            let pr1 = eval_corner(u1, 1.0);
                            let pl1 = eval_corner(u1, 0.0);
                            if (pl1.y - pl0.y).abs() < 0.2
                                && (pr1.y - pr0.y).abs() < 0.2
                                && (pr0.x - pl0.x).abs() < 2.0
                            {
                                continue;
                            }
                            let strip_path = Path::new(|b| {
                                b.move_to(pl0);
                                b.line_to(pr0);
                                b.line_to(Point::new(pr1.x, pr1.y + 0.5));
                                b.line_to(Point::new(pl1.x, pl1.y + 0.5));
                                b.close();
                            });
                            let is_header = i * 5 < strips;
                            frame.fill(&strip_path, self.strip(is_header));
                        }
                    }
                    MinimizeStyle::Slide => {
                        // Smooth vertical slide down toward the Dock target with fade.
                        let e = p * p * (3.0 - 2.0 * p);
                        let target_y = dock_y - win_h * 0.35;
                        let y = win_y + (target_y - win_y) * e;
                        let alpha = (1.0 - e).clamp(0.0, 1.0);
                        self.draw_window(
                            frame,
                            win_x,
                            y,
                            win_w,
                            win_h,
                            alpha,
                            "Notes — Slide",
                            false,
                        );
                    }
                    MinimizeStyle::Fade => {
                        // Gentle in-place shrink (1.0 -> 0.92) + smooth opacity fade.
                        let e = p * p * (3.0 - 2.0 * p);
                        let sc = 1.0 - 0.08 * e;
                        let cur_w = win_w * sc;
                        let cur_h = win_h * sc;
                        let cx = win_x + win_w * 0.5;
                        let cy = win_y + win_h * 0.5;
                        let alpha = (1.0 - e).clamp(0.0, 1.0);
                        self.draw_window(
                            frame,
                            cx - cur_w * 0.5,
                            cy - cur_h * 0.5,
                            cur_w,
                            cur_h,
                            alpha,
                            "Notes — Fade",
                            false,
                        );
                    }
                }

                // Subtle indicator under Dock icon #4 when minimized
                if p > 0.85 {
                    frame.fill(
                        &Path::circle(Point::new(dock_x, h - 4.0), 2.2),
                        Color::from_rgba(1.0, 1.0, 1.0, ((p - 0.85) / 0.15).clamp(0.0, 1.0)),
                    );
                }
            }
            Scene::Workspace => {
                let p = if self.enabled { cubic_bezier(self.bezier_pts, raw_t) } else { 1.0 };
                let is_slidefade = self.bezier_style.contains("slidefade");
                let is_fade = self.bezier_style == "fade";
                let shift = if is_fade {
                    0.0
                } else if is_slidefade {
                    w * 0.26
                } else {
                    w * 0.62
                };
                let out_alpha = if is_fade || is_slidefade { 1.0 - raw_t } else { 1.0 };
                let in_alpha = if is_fade || is_slidefade { raw_t } else { 1.0 };
                let win_w = (w * 0.36).clamp(150.0, 212.0);
                let win_h = 104.0_f32;
                let center_x = (w - win_w) * 0.5;
                self.draw_window(
                    frame,
                    center_x - 36.0 - p * shift,
                    44.0,
                    win_w,
                    win_h,
                    out_alpha,
                    "Workspace 1 — Browser",
                    false,
                );
                self.draw_window(
                    frame,
                    center_x + 24.0 + (1.0 - p) * shift,
                    44.0,
                    win_w,
                    win_h,
                    in_alpha,
                    "Workspace 2 — Code",
                    false,
                );
            }
            Scene::Popup => {
                let p = if self.enabled { cubic_bezier(self.bezier_pts, raw_t) } else { 1.0 };
                let base_w = 152.0_f32;
                let base_h = 112.0_f32;
                let mut sc = 1.0_f32;
                let mut dy = 0.0_f32;
                let mut alpha = (raw_t * 2.2).clamp(0.0, 1.0);

                if self.bezier_style.starts_with("popin") {
                    let start_sc = if self.bezier_style.contains("92") { 0.92 } else { 0.85 };
                    sc = start_sc + (1.0 - start_sc) * p;
                    dy = (1.0 - p) * -10.0;
                } else if self.bezier_style.starts_with("slidefade") {
                    dy = (1.0 - p) * -22.0;
                    alpha = raw_t.clamp(0.0, 1.0);
                } else if self.bezier_style.starts_with("slide") {
                    dy = (1.0 - p) * -36.0;
                    alpha = 1.0;
                } else if self.bezier_style == "fade" {
                    alpha = p.clamp(0.0, 1.0);
                } else if self.bezier_style == "gnomed" {
                    sc = 0.72 + 0.28 * p;
                    dy = (1.0 - p) * -14.0;
                }

                let pw = base_w * sc;
                let ph = base_h * sc;
                let px = w - pw - 14.0;
                let py = 28.0 + dy;
                self.draw_window(frame, px, py, pw, ph, alpha, "Control Center", true);
            }
        }

    }
}

// =============================================================================
// Canvas 2: Miniature Curve Preview for Home Up Preset Cards
// =============================================================================

struct MiniCurveCanvas {
    pts: Option<[f32; 4]>,
    color: Color,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for MiniCurveCanvas {
    type State = Drawn<(Option<[f32; 4]>, Color)>;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        vec![state.draw(renderer, bounds.size(), (self.pts, self.color), |frame| self.paint(frame, bounds))]
    }
}

impl MiniCurveCanvas {
    fn paint(&self, frame: &mut Frame<cosmic::Renderer>, bounds: Rectangle) {
        let pad_x = 4.0_f32;
        let pad_top = 5.0_f32;
        let pad_bot = 3.0_f32;
        let w = (bounds.width - 2.0 * pad_x).max(1.0);
        let h = (bounds.height - pad_top - pad_bot).max(1.0);

        let pt = |x: f32, y: f32| Point::new(pad_x + x * w, pad_top + (1.0 - y) * h);

        match self.pts {
            Some([x1, y1, x2, y2]) => {
                let path = Path::new(|b| {
                    b.move_to(pt(0.0, 0.0));
                    b.bezier_curve_to(pt(x1, y1), pt(x2, y2), pt(1.0, 1.0));
                });
                frame.stroke(
                    &path,
                    Stroke::default()
                        .with_color(self.color)
                        .with_width(2.0)
                        .with_line_cap(LineCap::Round),
                );
            }
            None => {
                let path = Path::new(|b| {
                    b.move_to(pt(0.0, 0.0));
                    b.line_to(pt(0.0, 1.0));
                    b.line_to(pt(1.0, 1.0));
                });
                let stroke = Stroke {
                    line_dash: LineDash { segments: &[3.0, 3.0], offset: 0 },
                    ..Stroke::default()
                        .with_color(self.color)
                        .with_width(1.8)
                        .with_line_cap(LineCap::Round)
                };
                frame.stroke(&path, stroke);
            }
        }

    }
}

// =============================================================================
// Canvas 3: Interactive Draggable Bézier Curve Editor (176×176 px)
// =============================================================================

struct BezierPlotCanvas {
    pts: [f32; 4],
    /// The stage's playback: the dot runs along the curve with it.
    run: Run,
    accent: Color,
    dark: bool,
}

/// A plot's state: its own playhead for the dot (stepped by the same frames
/// as the stage's), the plot kept until it changes, and the dot kept while
/// the playback is at rest.
#[derive(Default)]
struct PlotState<K> {
    head: Playhead,
    plot: Drawn<K>,
    /// Kept for the plot it sits on and the playhead's place.
    dot: Drawn<(K, u32)>,
    /// The Bézier handle held (1 = P1, 2 = P2).
    dragging: Option<u8>,
}

impl<K: PartialEq + Clone> PlotState<K> {
    /// The dot's frames, asked for while the playback runs.
    fn step(&mut self, run: Run, event: &Event) -> Option<Action<Msg>> {
        self.head.update(run, event).then(Action::request_redraw)
    }

    /// The plot (kept) and the dot at the playhead (kept at rest).
    fn layers(
        &self,
        renderer: &cosmic::Renderer,
        size: Size,
        run: Run,
        key: K,
        plot: impl FnOnce(&mut Frame<cosmic::Renderer>),
        dot: impl FnOnce(&mut Frame<cosmic::Renderer>, f32),
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let t = self.head.t(run);
        let plot = self.plot.draw(renderer, size, key.clone(), plot);
        // The dot sits on the curve: a new curve (a Bézier handle dragged, the
        // spring's bounce or settle changed) moves it even at rest.
        let dot = self.dot.draw(renderer, size, (key, t.to_bits()), |frame| dot(frame, t));
        vec![plot, dot]
    }
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for BezierPlotCanvas {
    type State = PlotState<([f32; 4], Color, bool, Option<u8>)>;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Msg>> {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_over(bounds) {
                    let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                    let p1 = graph_to_px(self.pts[0], self.pts[1], bounds.size());
                    let p2 = graph_to_px(self.pts[2], self.pts[3], bounds.size());
                    let d1 = local.distance(p1);
                    let d2 = local.distance(p2);
                    if d1 < 22.0 || d2 < 22.0 {
                        let handle = if d1 <= d2 { 1 } else { 2 };
                        state.dragging = Some(handle);
                        let (bx, by) = px_to_graph(pos, bounds);
                        return Some(Action::publish(Msg::BezierDrag(handle, bx, by)).and_capture());
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let Some(handle) = state.dragging
                    && let Some(pos) = cursor.position()
                {
                    let (bx, by) = px_to_graph(pos, bounds);
                    return Some(Action::publish(Msg::BezierDrag(handle, bx, by)).and_capture());
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging.take().is_some() {
                    return Some(Action::publish(Msg::BezierDragEnd).and_capture());
                }
            }
            _ => {}
        }
        state.step(self.run, event)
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
        let key = (self.pts, self.accent, self.dark, dragging);
        let plot = |frame: &mut Frame<cosmic::Renderer>| {
            let size = bounds.size();
            draw_unit_grid(frame, size, self.dark);

            let p0 = graph_to_px(0.0, 0.0, size);
            let p3 = graph_to_px(1.0, 1.0, size);
            let p1 = graph_to_px(self.pts[0], self.pts[1], size);
            let p2 = graph_to_px(self.pts[2], self.pts[3], size);

            // Handle tangent arms
            let arm_c = if self.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.30)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.26)
            };
            let arm_stroke = Stroke::default().with_color(arm_c).with_width(1.3);
            frame.stroke(&Path::line(p0, p1), arm_stroke);
            frame.stroke(&Path::line(p3, p2), arm_stroke);

            // Cubic Bézier curve in look.accent
            let curve = Path::new(|b| {
                b.move_to(p0);
                b.bezier_curve_to(p1, p2, p3);
            });
            frame.stroke(
                &curve,
                Stroke::default()
                    .with_color(self.accent)
                    .with_width(2.6)
                    .with_line_cap(LineCap::Round),
            );

            // Draggable P1 (blue) & P2 (violet) handles
            let handles = [
                (1_u8, p1, Color::from_rgb8(0x2F, 0x7C, 0xF6)),
                (2_u8, p2, Color::from_rgb8(0x7C, 0x3A, 0xED)),
            ];
            for (id, pt, col) in handles {
                let r = if dragging == Some(id) { 7.0 } else { 5.8 };
                frame.fill(&Path::circle(pt, r), col);
                frame.stroke(
                    &Path::circle(pt, r),
                    Stroke::default().with_color(Color::WHITE).with_width(1.8),
                );
            }
        };
        let dot = |frame: &mut Frame<cosmic::Renderer>, t: f32| {
            let size = bounds.size();
            draw_progress_dot(frame, graph_to_px(t, cubic_bezier(self.pts, t), size));
        };
        state.layers(renderer, bounds.size(), self.run, key, plot, dot)
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.dragging.is_some() {
            return mouse::Interaction::Grabbing;
        }
        if let Some(pos) = cursor.position_over(bounds) {
            let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
            let p1 = graph_to_px(self.pts[0], self.pts[1], bounds.size());
            let p2 = graph_to_px(self.pts[2], self.pts[3], bounds.size());
            if local.distance(p1) < 16.0 || local.distance(p2) < 16.0 {
                return mouse::Interaction::Grab;
            }
            return mouse::Interaction::Crosshair;
        }
        mouse::Interaction::default()
    }
}

// =============================================================================
// Canvas 4: Spring Response Plot (176×176 px)
// =============================================================================

struct SpringPlotCanvas {
    settle_ms: f32,
    k: u32,
    c: u32,
    /// The stage's playback: the dot runs along the response with it.
    run: Run,
    accent: Color,
    dark: bool,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for SpringPlotCanvas {
    type State = PlotState<(f32, u32, u32, Color, bool)>;

    fn update(&self, state: &mut Self::State, event: &Event, _bounds: Rectangle, _cursor: mouse::Cursor) -> Option<Action<Msg>> {
        state.step(self.run, event)
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let size = bounds.size();
        let total_sec = ((self.settle_ms / 1000.0) * 1.45).max(0.25);
        let key = (self.settle_ms, self.k, self.c, self.accent, self.dark);
        let plot = |frame: &mut Frame<cosmic::Renderer>| {
            draw_unit_grid(frame, size, self.dark);
            let samples = 100_usize;
            let path = Path::new(|b| {
                for i in 0..=samples {
                    let u = i as f32 / samples as f32;
                    let v = eval_spring(u * total_sec, self.k, self.c).clamp(-0.25, 1.35);
                    let pt = graph_to_px(u, v, size);
                    if i == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
            });
            frame.stroke(
                &path,
                Stroke::default()
                    .with_color(self.accent)
                    .with_width(2.4)
                    .with_line_cap(LineCap::Round)
                    .with_line_join(LineJoin::Round),
            );
        };
        let dot = |frame: &mut Frame<cosmic::Renderer>, t: f32| {
            let v = eval_spring(t * total_sec, self.k, self.c).clamp(-0.25, 1.35);
            draw_progress_dot(frame, graph_to_px(t, v, size));
        };
        state.layers(renderer, size, self.run, key, plot, dot)
    }
}

// =============================================================================
// Canvas 5: Minimize Effect Silhouette Visualizer (192×192 px)
// =============================================================================

struct GeniePlotCanvas {
    style: MinimizeStyle,
    curve: f32,
    grid: u32,
    accent: Color,
    dark: bool,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for GeniePlotCanvas {
    type State = Drawn<(MinimizeStyle, f32, u32, Color, bool)>;

    fn draw(
        &self,
        state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let key = (self.style, self.curve, self.grid, self.accent, self.dark);
        vec![state.draw(renderer, bounds.size(), key, |frame| self.paint(frame, bounds))]
    }
}

impl GeniePlotCanvas {
    fn paint(&self, frame: &mut Frame<cosmic::Renderer>, bounds: Rectangle) {
        let w = bounds.width;
        let h = bounds.height;
        let top = 16.0_f32;
        let bot = h - 22.0;
        let left_top = 24.0_f32;
        let right_top = w - 24.0;
        let fill_c = Color {
            a: if self.dark { 0.22 } else { 0.14 },
            ..self.accent
        };
        let stroke_main = Stroke::default()
            .with_color(self.accent)
            .with_width(2.2)
            .with_line_join(LineJoin::Round);

        match self.style {
            MinimizeStyle::Genie => {
                let half_top = (right_top - left_top) * 0.5;
                let half_bot = 11.0_f32;
                let pinch_span = (half_top - half_bot).max(4.0);
                let exp = (1.4 * self.curve).max(0.2);

                let edge_x = |t: f32| -> (f32, f32, f32) {
                    let pinch = (t * PI * 0.5).sin().powf(exp);
                    let y = top + t * (bot - top);
                    let xl = left_top + pinch * pinch_span;
                    let xr = right_top - pinch * pinch_span;
                    (xl, xr, y)
                };

                let steps = 40_usize;
                let funnel = Path::new(|b| {
                    for i in 0..=steps {
                        let (xl, _, y) = edge_x(i as f32 / steps as f32);
                        if i == 0 {
                            b.move_to(Point::new(xl, y));
                        } else {
                            b.line_to(Point::new(xl, y));
                        }
                    }
                    for i in (0..=steps).rev() {
                        let (_, xr, y) = edge_x(i as f32 / steps as f32);
                        b.line_to(Point::new(xr, y));
                    }
                    b.close();
                });

                frame.fill(&funnel, fill_c);

                let mesh_rows = (self.grid / 2).clamp(6, 12);
                let mesh_c = Color { a: if self.dark { 0.22 } else { 0.18 }, ..self.accent };
                let mesh_stroke = Stroke::default().with_color(mesh_c).with_width(0.8);
                for i in 1..mesh_rows {
                    let (xl, xr, y) = edge_x(i as f32 / mesh_rows as f32);
                    frame.stroke(&Path::line(Point::new(xl, y), Point::new(xr, y)), mesh_stroke);
                }

                frame.stroke(&funnel, stroke_main);

                let target_w = 26.0_f32;
                frame.fill(
                    &rounded_rect((w - target_w) * 0.5, bot + 4.0, target_w, 8.0, 4.0),
                    Color { a: 0.70, ..self.accent },
                );
            }
            MinimizeStyle::Scale => {
                // Proportional shrinking frames gliding toward the Dock target.
                let full_w = right_top - left_top;
                let full_h = 68.0_f32;
                let cx = w * 0.5;
                let dock_y = bot + 8.0;

                // Subtle perspective guide rails from top corners to Dock target
                let guide_c = Color { a: if self.dark { 0.24 } else { 0.20 }, ..self.accent };
                let guide_stroke = Stroke {
                    line_dash: LineDash { segments: &[3.0, 3.0], offset: 0 },
                    ..Stroke::default().with_color(guide_c).with_width(1.1)
                };
                frame.stroke(
                    &Path::line(Point::new(left_top, top + 6.0), Point::new(cx - 12.0, bot)),
                    guide_stroke,
                );
                frame.stroke(
                    &Path::line(Point::new(right_top, top + 6.0), Point::new(cx + 12.0, bot)),
                    guide_stroke,
                );

                for &(step, a_mul) in &[(0.0_f32, 0.24_f32), (0.36, 0.45), (0.70, 0.78)] {
                    let sc = 1.0 - 0.70 * step;
                    let rw = full_w * sc;
                    let rh = full_h * sc;
                    let cy = (top + full_h * 0.5) + (dock_y - 16.0 - (top + full_h * 0.5)) * step;
                    let rect = rounded_rect(cx - rw * 0.5, cy - rh * 0.5, rw, rh, 7.0 * sc + 2.0);
                    frame.fill(&rect, Color { a: fill_c.a * a_mul * 1.4, ..self.accent });
                    frame.stroke(
                        &rect,
                        Stroke::default()
                            .with_color(Color { a: 0.35 + 0.65 * a_mul, ..self.accent })
                            .with_width(if step > 0.6 { 2.0 } else { 1.3 }),
                    );
                }

                let target_w = 26.0_f32;
                frame.fill(
                    &rounded_rect((w - target_w) * 0.5, bot + 4.0, target_w, 8.0, 4.0),
                    Color { a: 0.70, ..self.accent },
                );
            }
            MinimizeStyle::Suck => {
                // Asymmetric corner-led pull silhouette into an off-center Dock target.
                let target_x = w * 0.64;
                let half_bot = 9.0_f32;
                let exp = (1.15 * self.curve).max(0.2);

                let edge_x = |t: f32| -> (f32, f32, f32) {
                    let y = top + t * (bot - top);
                    let pull_l = t.powf(exp * 1.35);
                    let pull_r = (t * PI * 0.5).sin().powf((exp * 0.65).max(0.25));
                    let xl = left_top + ((target_x - half_bot) - left_top) * pull_l;
                    let xr = right_top + ((target_x + half_bot) - right_top) * pull_r;
                    (xl, xr, y)
                };

                let steps = 40_usize;
                let shape = Path::new(|b| {
                    for i in 0..=steps {
                        let (xl, _, y) = edge_x(i as f32 / steps as f32);
                        if i == 0 {
                            b.move_to(Point::new(xl, y));
                        } else {
                            b.line_to(Point::new(xl, y));
                        }
                    }
                    for i in (0..=steps).rev() {
                        let (_, xr, y) = edge_x(i as f32 / steps as f32);
                        b.line_to(Point::new(xr, y));
                    }
                    b.close();
                });

                frame.fill(&shape, fill_c);

                let mesh_rows = (self.grid / 2).clamp(6, 12);
                let mesh_c = Color { a: if self.dark { 0.22 } else { 0.18 }, ..self.accent };
                let mesh_stroke = Stroke::default().with_color(mesh_c).with_width(0.8);
                for i in 1..mesh_rows {
                    let (xl, xr, y) = edge_x(i as f32 / mesh_rows as f32);
                    frame.stroke(&Path::line(Point::new(xl, y), Point::new(xr, y)), mesh_stroke);
                }

                frame.stroke(&shape, stroke_main);

                let target_w = 24.0_f32;
                frame.fill(
                    &rounded_rect(target_x - target_w * 0.5, bot + 4.0, target_w, 8.0, 4.0),
                    Color { a: 0.70, ..self.accent },
                );
            }
            MinimizeStyle::Slide => {
                // Full-width frames sliding vertically downward with stepped fade.
                let rw = right_top - left_top - 12.0;
                let rx = (w - rw) * 0.5;
                let rh = 58.0_f32;

                for &(offset_y, alpha) in &[(0.0_f32, 0.90_f32), (28.0, 0.50), (56.0, 0.24)] {
                    let rect = rounded_rect(rx, top + offset_y, rw, rh, 8.0);
                    frame.fill(&rect, Color { a: fill_c.a * alpha * 1.3, ..self.accent });
                    frame.stroke(
                        &rect,
                        Stroke::default()
                            .with_color(Color { a: alpha, ..self.accent })
                            .with_width(if offset_y == 0.0 { 2.0 } else { 1.3 }),
                    );
                }

                // Downward arrow indicator
                let cx = w * 0.5;
                let ay0 = top + 72.0;
                let ay1 = bot - 4.0;
                let arrow = Path::new(|b| {
                    b.move_to(Point::new(cx, ay0));
                    b.line_to(Point::new(cx, ay1));
                    b.move_to(Point::new(cx - 6.0, ay1 - 7.0));
                    b.line_to(Point::new(cx, ay1));
                    b.line_to(Point::new(cx + 6.0, ay1 - 7.0));
                });
                frame.stroke(
                    &arrow,
                    Stroke::default()
                        .with_color(self.accent)
                        .with_width(2.0)
                        .with_line_cap(LineCap::Round)
                        .with_line_join(LineJoin::Round),
                );

                let target_w = 26.0_f32;
                frame.fill(
                    &rounded_rect((w - target_w) * 0.5, bot + 4.0, target_w, 8.0, 4.0),
                    Color { a: 0.70, ..self.accent },
                );
            }
            MinimizeStyle::Fade => {
                // Concentric in-place frames (1.0 -> 0.92) illustrating soft shrink + fade.
                let outer_w = right_top - left_top - 8.0;
                let outer_h = 92.0_f32;
                let cx = w * 0.5;
                let cy = h * 0.5;

                let outer = rounded_rect(cx - outer_w * 0.5, cy - outer_h * 0.5, outer_w, outer_h, 10.0);
                let dashed = Stroke {
                    line_dash: LineDash { segments: &[4.0, 4.0], offset: 0 },
                    ..Stroke::default()
                        .with_color(Color { a: 0.45, ..self.accent })
                        .with_width(1.4)
                };
                frame.stroke(&outer, dashed);

                let mid_w = outer_w * 0.92;
                let mid_h = outer_h * 0.92;
                let mid = rounded_rect(cx - mid_w * 0.5, cy - mid_h * 0.5, mid_w, mid_h, 9.0);
                frame.fill(&mid, fill_c);
                frame.stroke(&mid, stroke_main);

                let inner_w = outer_w * 0.80;
                let inner_h = outer_h * 0.80;
                let inner = rounded_rect(cx - inner_w * 0.5, cy - inner_h * 0.5, inner_w, inner_h, 8.0);
                frame.fill(&inner, Color { a: fill_c.a * 0.75, ..self.accent });
            }
        }

    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use cosmic::iced::core::renderer::Headless;

    use super::*;

    #[test]
    fn a_stored_style_is_the_effect_lume_comp_makes_of_it() {
        let made: Vec<usize> = STYLES.iter().map(|s| effect_of(s)).collect();
        assert_eq!(made, [0, 0, 1, 1, 2, 0]);
        // the style each is stored as is one the page knows, and the effect itself
        for (i, (_, style)) in EFFECTS.iter().enumerate() {
            assert!(STYLES.contains(style));
            assert_eq!(effect_of(style), i);
        }
    }

    /// Values no control of the page could give, and digits an `f32` would lose.
    #[test]
    fn what_the_page_leaves_out_is_stored_as_it_was() {
        let file = std::env::temp_dir().join(format!("lume-settings-motion-kept-{}.json", std::process::id()));
        let motion = serde_json::json!({
            "enabled": true,
            "workspace": {"style": "slidevert", "dur_ms": 3333, "pts": [0.23, 7.0, 0.32, 1.0], "note": "mine"},
            "genie": {"style": "genie", "duration_ms": 300, "curve": 0.95, "grid": 64},
        });
        std::fs::write(&file, serde_json::json!({ MOTION_KEY: motion, "other": 0.23 }).to_string()).unwrap();
        let mut store = Store::open(&file);
        let hidden = |control| !super::super::decorations::UNREAD.contains(&control);

        let mut cfg = MotionConfig::load(&store);
        cfg.open.dur_ms = 240;
        cfg.genie.duration_ms = 200;
        save(&cfg, &mut store, hidden);
        // a set of the page is only of what it shows
        let set = with_hidden_of(&cfg, MotionConfig::from_preset(MotionPreset::Elastic), hidden);
        assert_eq!((&set.workspace, &set.popup, set.genie.grid), (&cfg.workspace, &cfg.popup, cfg.genie.grid));
        assert_ne!(set.open, cfg.open);
        save(&set, &mut store, hidden);

        let after = Store::open(&file);
        let kept = after.get(MOTION_KEY).unwrap();
        assert_eq!(kept["workspace"], motion["workspace"]);
        assert_eq!(kept.get("popup"), None);
        assert_eq!(kept["genie"]["grid"], 64);
        assert_eq!(after.get("other").unwrap(), 0.23);
        assert_eq!(MotionConfig::load(&after).open, set.open);

        // all of it shown: all of it written, as before
        save(&set, &mut store, |_| true);
        assert_eq!(store.get(MOTION_KEY), Some(&set.to_json()));
        let _ = std::fs::remove_file(&file);
    }

    /// Before, the dot was kept by the playhead's place alone: at rest
    /// (`t = 1`) a new curve redrew the plot and left the dot where the old
    /// curve ended (off the new one) until the next play.
    #[test]
    fn the_dot_is_drawn_again_when_the_curve_changes_at_rest() {
        let _letters = crate::harness::letters();
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
        let state: PlotState<(f32, u32, u32)> = PlotState::default();
        let size = cosmic::iced::Size::new(176.0, 176.0);
        let built = Cell::new(0);
        let draw = |key: (f32, u32, u32)| {
            let _ = state.layers(&renderer, size, Run::REST, key, |_| {}, |_, _| built.set(built.get() + 1));
        };
        draw((300.0, 170, 26));
        assert_eq!(built.get(), 1);
        draw((300.0, 170, 26));
        assert_eq!(built.get(), 1, "the same curve at rest: kept");
        draw((300.0, 220, 26));
        assert_eq!(built.get(), 2, "a new bounce: the dot moves onto the new curve");
    }
}
