// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings → Hyprland Studio: pure-Rust motion curves, spring solver, Genie
//! config, focus/window behavior, shortcut overrides, and atomic generation of
//! `~/.config/hypr/config/gui_overrides.lua`.

use crate::store::Store;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

pub const CURVE_PRESETS: &[(&str, [f32; 4])] = &[
    ("overshoot",       [0.50, 0.90, 0.10, 1.16]),
    ("emphasized",      [0.05, 0.70, 0.10, 1.00]),
    ("emphasizedAccel", [0.30, 0.00, 0.80, 0.15]),
    ("easeOutQuint",    [0.23, 1.00, 0.32, 1.00]),
    ("quick",           [0.15, 0.00, 0.10, 1.00]),
];

pub const STYLES: &[&str] = &[
    "popin 85%",
    "popin 92%",
    "slide",
    "slidefade 12%",
    "fade",
    "gnomed",
];

const MOTION_KEY: &str = "hypr_motion";
const FOCUS_KEY: &str = "hypr_focus";
const SHORTCUTS_KEY: &str = "hypr_shortcuts";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionPreset {
    LumeDefault,
    MacosSmooth,
    Snappy,
    Elastic,
    Reduced,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BezierAnim {
    pub style: String,
    pub dur_ms: u32,
    pub curve_name: String,
    pub pts: [f32; 4],
}

impl BezierAnim {
    fn to_json(&self) -> Value {
        json!({
            "style": self.style,
            "dur_ms": self.dur_ms,
            "curve_name": self.curve_name,
            "pts": [self.pts[0], self.pts[1], self.pts[2], self.pts[3]],
        })
    }

    fn from_value(v: Option<&Value>, default: Self) -> Self {
        let Some(obj) = v.and_then(Value::as_object) else {
            return default;
        };
        let style = obj
            .get("style")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(default.style);
        let dur_ms = obj
            .get("dur_ms")
            .and_then(value_u32)
            .map(|d| d.clamp(20, 2000))
            .unwrap_or(default.dur_ms);
        let curve_name = obj
            .get("curve_name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(default.curve_name);
        let pts = obj
            .get("pts")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 4)
            .and_then(|a| {
                Some([
                    a[0].as_f64()? as f32,
                    a[1].as_f64()? as f32,
                    a[2].as_f64()? as f32,
                    a[3].as_f64()? as f32,
                ])
            })
            .map(|[x1, y1, x2, y2]| {
                [
                    x1.clamp(0.0, 1.0),
                    y1.clamp(-0.5, 2.0),
                    x2.clamp(0.0, 1.0),
                    y2.clamp(-0.5, 2.0),
                ]
            })
            .unwrap_or(default.pts);
        Self { style, dur_ms, curve_name, pts }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpringConfig {
    pub settle_ms: f32,
    pub bounce_pct: f32,
}

impl SpringConfig {
    /// Returns (stiffness_k, damping_c, zeta, omega_n) using the exact analytical inversion.
    pub fn solve(&self) -> (u32, u32, f32, f32) {
        let ts = (self.settle_ms / 1000.0).max(0.06);
        let zeta = if self.bounce_pct > 0.1 {
            let os = (self.bounce_pct / 100.0).clamp(0.001, 0.95);
            let ln = os.ln();
            let pi = std::f32::consts::PI;
            -ln / (pi * pi + ln * ln).sqrt()
        } else {
            0.99
        };
        let wn = 4.0 / (zeta * ts);
        let k = (wn * wn).round().max(1.0) as u32;
        let c = (2.0 * zeta * wn).round().max(1.0) as u32;
        (k, c, zeta, wn)
    }

    fn to_json(&self) -> Value {
        json!({
            "settle_ms": self.settle_ms,
            "bounce_pct": self.bounce_pct,
        })
    }

    fn from_value(v: Option<&Value>, default: Self) -> Self {
        let Some(obj) = v.and_then(Value::as_object) else {
            return default;
        };
        let settle_ms = obj
            .get("settle_ms")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| (f as f32).clamp(60.0, 1000.0))
            .unwrap_or(default.settle_ms);
        let bounce_pct = obj
            .get("bounce_pct")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| (f as f32).clamp(0.0, 40.0))
            .unwrap_or(default.bounce_pct);
        Self { settle_ms, bounce_pct }
    }
}

/// Window minimize animation effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MinimizeStyle {
    #[default]
    Genie,
    Scale,
    Suck,
    Slide,
    Fade,
}

impl MinimizeStyle {
    pub const ALL: &'static [Self] = &[
        Self::Genie,
        Self::Scale,
        Self::Suck,
        Self::Slide,
        Self::Fade,
    ];

    /// Canonical `snake_case` wire name written to JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Genie => "genie",
            Self::Scale => "scale",
            Self::Suck => "suck",
            Self::Slide => "slide",
            Self::Fade => "fade",
        }
    }

    /// Parses a `snake_case` wire name (case-insensitive).
    pub fn from_str_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "genie" => Some(Self::Genie),
            "scale" => Some(Self::Scale),
            "suck" => Some(Self::Suck),
            "slide" => Some(Self::Slide),
            "fade" => Some(Self::Fade),
            _ => None,
        }
    }

    /// User-facing English label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Genie => "Genie",
            Self::Scale => "Scale",
            Self::Suck => "Suck",
            Self::Slide => "Slide",
            Self::Fade => "Fade",
        }
    }

    /// Short user-facing description shown in Settings.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Genie => "Liquid funnel into the Dock",
            Self::Scale => "Proportional glide into the Dock",
            Self::Suck => "Asymmetric pull into the Dock",
            Self::Slide => "Smooth vertical slide into the Dock",
            Self::Fade => "Gentle in-place shrink and fade",
        }
    }

    /// Whether this effect uses mesh warp parameters (`curve` and `grid`).
    pub const fn uses_mesh(self) -> bool {
        matches!(self, Self::Genie | Self::Suck)
    }
}

impl std::fmt::Display for MinimizeStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl std::str::FromStr for MinimizeStyle {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_str_name(s).ok_or_else(|| format!("unknown minimize style: {s:?}"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenieConfig {
    pub style: MinimizeStyle,
    pub duration_ms: u32,
    pub curve: f32,
    pub grid: u32,
}

impl Default for GenieConfig {
    fn default() -> Self {
        Self {
            style: MinimizeStyle::Genie,
            duration_ms: 260,
            curve: 0.90,
            grid: 16,
        }
    }
}

impl GenieConfig {
    fn to_json(&self) -> Value {
        json!({
            "style": self.style.as_str(),
            "duration_ms": self.duration_ms,
            "curve": self.curve,
            "grid": self.grid,
        })
    }

    fn from_value(v: Option<&Value>, default: Self) -> Self {
        let Some(obj) = v.and_then(Value::as_object) else {
            return default;
        };
        let style = obj
            .get("style")
            .and_then(Value::as_str)
            .and_then(MinimizeStyle::from_str_name)
            .unwrap_or(default.style);
        let duration_ms = obj
            .get("duration_ms")
            .and_then(value_u32)
            .map(|d| d.clamp(60, 1200))
            .unwrap_or(default.duration_ms);
        let curve = obj
            .get("curve")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| (f as f32).clamp(0.30, 1.80))
            .unwrap_or(default.curve);
        let grid = obj
            .get("grid")
            .and_then(value_u32)
            .map(|g| g.clamp(6, 32))
            .unwrap_or(default.grid);
        Self { style, duration_ms, curve, grid }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MotionConfig {
    pub enabled: bool,
    pub global_speed: f32,
    pub open: BezierAnim,
    pub workspace: BezierAnim,
    pub popup: BezierAnim,
    pub spring: SpringConfig,
    pub genie: GenieConfig,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            global_speed: 1.0,
            open: BezierAnim {
                style: "popin 85%".into(),
                dur_ms: 180,
                curve_name: "overshoot".into(),
                pts: [0.50, 0.90, 0.10, 1.16],
            },
            workspace: BezierAnim {
                style: "slidefade 12%".into(),
                dur_ms: 120,
                curve_name: "emphasized".into(),
                pts: [0.05, 0.70, 0.10, 1.00],
            },
            popup: BezierAnim {
                style: "popin 92%".into(),
                dur_ms: 160,
                curve_name: "emphasized".into(),
                pts: [0.05, 0.70, 0.10, 1.00],
            },
            spring: SpringConfig { settle_ms: 180.0, bounce_pct: 4.8 },
            genie: GenieConfig { style: MinimizeStyle::Genie, duration_ms: 260, curve: 0.90, grid: 16 },
        }
    }
}

impl MotionConfig {
    pub fn from_preset(preset: MotionPreset) -> Self {
        match preset {
            MotionPreset::LumeDefault => Self::default(),
            MotionPreset::MacosSmooth => Self {
                enabled: true,
                global_speed: 1.0,
                open: BezierAnim {
                    style: "popin 92%".into(),
                    dur_ms: 220,
                    curve_name: "emphasized".into(),
                    pts: [0.05, 0.70, 0.10, 1.00],
                },
                workspace: BezierAnim {
                    style: "slide".into(),
                    dur_ms: 210,
                    curve_name: "easeOutQuint".into(),
                    pts: [0.23, 1.00, 0.32, 1.00],
                },
                popup: BezierAnim {
                    style: "popin 92%".into(),
                    dur_ms: 180,
                    curve_name: "emphasized".into(),
                    pts: [0.05, 0.70, 0.10, 1.00],
                },
                spring: SpringConfig { settle_ms: 220.0, bounce_pct: 0.5 },
                genie: GenieConfig { style: MinimizeStyle::Genie, duration_ms: 310, curve: 0.95, grid: 16 },
            },
            MotionPreset::Snappy => Self {
                enabled: true,
                global_speed: 0.85,
                open: BezierAnim {
                    style: "popin 92%".into(),
                    dur_ms: 120,
                    curve_name: "quick".into(),
                    pts: [0.15, 0.00, 0.10, 1.00],
                },
                workspace: BezierAnim {
                    style: "slidefade 12%".into(),
                    dur_ms: 100,
                    curve_name: "quick".into(),
                    pts: [0.15, 0.00, 0.10, 1.00],
                },
                popup: BezierAnim {
                    style: "popin 92%".into(),
                    dur_ms: 110,
                    curve_name: "quick".into(),
                    pts: [0.15, 0.00, 0.10, 1.00],
                },
                spring: SpringConfig { settle_ms: 120.0, bounce_pct: 0.0 },
                genie: GenieConfig { style: MinimizeStyle::Scale, duration_ms: 180, curve: 0.75, grid: 16 },
            },
            MotionPreset::Elastic => Self {
                enabled: true,
                global_speed: 1.0,
                open: BezierAnim {
                    style: "popin 85%".into(),
                    dur_ms: 240,
                    curve_name: "overshoot".into(),
                    pts: [0.42, 0.95, 0.14, 1.28],
                },
                workspace: BezierAnim {
                    style: "slide".into(),
                    dur_ms: 220,
                    curve_name: "overshoot".into(),
                    pts: [0.40, 0.90, 0.16, 1.14],
                },
                popup: BezierAnim {
                    style: "popin 85%".into(),
                    dur_ms: 200,
                    curve_name: "overshoot".into(),
                    pts: [0.45, 0.92, 0.12, 1.20],
                },
                spring: SpringConfig { settle_ms: 240.0, bounce_pct: 11.0 },
                genie: GenieConfig { style: MinimizeStyle::Genie, duration_ms: 300, curve: 1.15, grid: 16 },
            },
            MotionPreset::Reduced => Self {
                enabled: false,
                ..Self::default()
            },
        }
    }

    pub fn load(store: &Store) -> Self {
        let Some(obj) = store.object(MOTION_KEY) else {
            return Self::default();
        };
        Self::from_map(obj)
    }

    /// Parses a `MotionConfig` from a JSON `Value`, falling back to defaults
    /// for any missing or invalid fields.
    pub fn from_json(v: &Value) -> Self {
        match v.as_object() {
            Some(obj) => Self::from_map(obj),
            None => Self::default(),
        }
    }

    fn from_map(obj: &Map<String, Value>) -> Self {
        let def = Self::default();
        let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(def.enabled);
        let global_speed = obj
            .get("global_speed")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite())
            .map(|f| (f as f32).clamp(0.25, 3.0))
            .unwrap_or(def.global_speed);
        let open = BezierAnim::from_value(obj.get("open"), def.open);
        let workspace = BezierAnim::from_value(obj.get("workspace"), def.workspace);
        let popup = BezierAnim::from_value(obj.get("popup"), def.popup);
        let spring = SpringConfig::from_value(obj.get("spring"), def.spring);
        let genie = GenieConfig::from_value(obj.get("genie"), def.genie);
        Self { enabled, global_speed, open, workspace, popup, spring, genie }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "global_speed": self.global_speed,
            "open": self.open.to_json(),
            "workspace": self.workspace.to_json(),
            "popup": self.popup.to_json(),
            "spring": self.spring.to_json(),
            "genie": self.genie.to_json(),
        })
    }

    pub fn save(&self, store: &mut Store) {
        if let Err(e) = store.set(MOTION_KEY, self.to_json()) {
            log::warn!("hypr_studio: save motion failed: {e}");
        }
    }

    fn lua_statements(&self) -> Vec<String> {
        let en = lua_bool(self.enabled);
        let speed_mul = self.global_speed.clamp(0.25, 3.0);
        let open_ds = ((self.open.dur_ms as f32) * speed_mul / 100.0).max(0.1);
        let open_out_ds = (open_ds * 0.78).max(0.1);
        let ws_ds = ((self.workspace.dur_ms as f32) * speed_mul / 100.0).max(0.1);
        let popup_ds = ((self.popup.dur_ms as f32) * speed_mul / 100.0).max(0.1);
        let popup_out_ds = (popup_ds * 0.75).max(0.1);
        let (k, c, _, _) = self.spring.solve();
        let genie_ms = ((self.genie.duration_ms as f32) * speed_mul).round().clamp(60.0, 1500.0) as u32;
        let genie_curve = self.genie.curve.clamp(0.35, 1.80);
        let genie_grid = self.genie.grid.clamp(6, 32);

        let [ox1, oy1, ox2, oy2] = self.open.pts;
        let [wx1, wy1, wx2, wy2] = self.workspace.pts;
        let [px1, py1, px2, py2] = self.popup.pts;

        // `fade` is not a valid style on `windows*` leaves in Hyprland.
        let win_style_frag = if self.open.style.trim().is_empty() || self.open.style.trim() == "fade" {
            String::new()
        } else {
            format!(", style = {}", lua_string(self.open.style.trim()))
        };
        let ws_style_frag = if self.workspace.style.trim().is_empty() {
            String::new()
        } else {
            format!(", style = {}", lua_string(self.workspace.style.trim()))
        };

        vec![
            format!("hl.config({{ animations = {{ enabled = {en} }} }})"),
            format!(
                "hl.curve(\"guiOpen\", {{ type = \"bezier\", points = {{ {{{ox1:.2}, {oy1:.2}}}, {{{ox2:.2}, {oy2:.2}}} }} }})"
            ),
            format!(
                "hl.curve(\"guiWorkspace\", {{ type = \"bezier\", points = {{ {{{wx1:.2}, {wy1:.2}}}, {{{wx2:.2}, {wy2:.2}}} }} }})"
            ),
            format!(
                "hl.curve(\"guiPopup\", {{ type = \"bezier\", points = {{ {{{px1:.2}, {py1:.2}}}, {{{px2:.2}, {py2:.2}}} }} }})"
            ),
            format!(
                "hl.curve(\"guiMoveSpring\", {{ type = \"spring\", mass = 1, stiffness = {k}, dampening = {c} }})"
            ),
            format!(
                "hl.animation({{ leaf = \"windowsIn\", enabled = {en}, speed = {open_ds:.2}, bezier = \"guiOpen\"{win_style_frag} }})"
            ),
            format!(
                "hl.animation({{ leaf = \"windowsOut\", enabled = {en}, speed = {open_out_ds:.2}, bezier = \"guiOpen\"{win_style_frag} }})"
            ),
            format!(
                "HyprAnimMove = {{ leaf = \"windowsMove\", enabled = {en}, speed = 1.0, spring = \"guiMoveSpring\" }}"
            ),
            "hl.animation(HyprAnimMove)".to_string(),
            format!(
                "HyprAnimWorkspaces = {{ leaf = \"workspaces\", enabled = {en}, speed = {ws_ds:.2}, bezier = \"guiWorkspace\"{ws_style_frag} }}"
            ),
            "hl.animation(HyprAnimWorkspaces)".to_string(),
            format!(
                "hl.animation({{ leaf = \"fadeLayersIn\", enabled = {en}, speed = {popup_ds:.2}, bezier = \"guiPopup\" }})"
            ),
            format!(
                "hl.animation({{ leaf = \"fadeLayersOut\", enabled = {en}, speed = {popup_out_ds:.2}, bezier = \"guiPopup\" }})"
            ),
            format!(
                "if hl.get_config(\"plugin.lume_winanim.enabled\") ~= nil then hl.config({{ plugin = {{ lume_winanim = {{ enabled = {en}, duration_ms = {genie_ms}, curve = {genie_curve:.2}, grid = {genie_grid} }} }} }}) end"
            ),
        ]
    }

    pub fn to_lua(&self) -> String {
        let mut out = String::from("-- Motion & Animations\n");
        out.push_str(&self.lua_statements().join("\n"));
        out
    }

    pub fn lua_eval_snippet(&self) -> String {
        self.lua_statements().join("; ")
    }
}

/// Evaluates cubic bezier y(t) for x(u)=t using Newton-Raphson.
pub fn cubic_bezier(pts: [f32; 4], t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let [x1, y1, x2, y2] = pts;
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;

    let mut u = t;
    for _ in 0..8 {
        let x = ((ax * u + bx) * u + cx) * u - t;
        let dx = (3.0 * ax * u + 2.0 * bx) * u + cx;
        if x.abs() < 1e-5 || dx.abs() < 1e-6 {
            break;
        }
        u -= x / dx;
    }
    u = u.clamp(0.0, 1.0);
    ((ay * u + by) * u + cy) * u
}

/// Evaluates analytical damped spring response x(t) for target 1.0.
pub fn eval_spring(t_sec: f32, k: u32, c: u32) -> f32 {
    if t_sec <= 0.0 {
        return 0.0;
    }
    let kf = k.max(1) as f32;
    let cf = c as f32;
    let wn = kf.sqrt();
    let zeta = cf / (2.0 * wn);
    if zeta < 0.999 {
        let wd = wn * (1.0 - zeta * zeta).sqrt();
        let e = (-zeta * wn * t_sec).exp();
        1.0 - e * ((wd * t_sec).cos() + (zeta * wn / wd) * (wd * t_sec).sin())
    } else if zeta > 1.001 {
        let sq = (zeta * zeta - 1.0).sqrt();
        let r1 = -wn * (zeta - sq);
        let r2 = -wn * (zeta + sq);
        let a = r2 / (r2 - r1);
        let b = -r1 / (r2 - r1);
        1.0 - (a * (r1 * t_sec).exp() + b * (r2 * t_sec).exp())
    } else {
        let e = (-wn * t_sec).exp();
        1.0 - e * (1.0 + wn * t_sec)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FocusConfig {
    pub hover_focus: bool,
    pub hover_delay_ms: u32,
    pub hover_raise: bool,
    pub ignore_fast_pass: bool,
    pub keep_focus_on_popovers: bool,
    pub warp_on_open: bool,
    pub clamp_topbar_ceiling: bool,
    pub default_floating: bool,
}

impl Default for FocusConfig {
    fn default() -> Self {
        Self {
            hover_focus: true,
            hover_delay_ms: 220,
            hover_raise: true,
            ignore_fast_pass: true,
            keep_focus_on_popovers: true,
            warp_on_open: true,
            clamp_topbar_ceiling: true,
            default_floating: true,
        }
    }
}

fn hover_raise_state_path() -> PathBuf {
    if let Ok(state) = std::env::var("XDG_STATE_HOME")
        && !state.is_empty()
    {
        return PathBuf::from(state).join("hypr-hover-raise");
    }
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".local/state/hypr-hover-raise")
}

impl FocusConfig {
    pub fn load(store: &Store) -> Self {
        let mut cfg = match store.object(FOCUS_KEY) {
            Some(obj) => Self::from_map(obj),
            None => Self::default(),
        };
        if let Ok(raw) = std::fs::read_to_string(hover_raise_state_path())
            && let Some(line) = raw.lines().next()
        {
            cfg.hover_raise = line.trim() != "0";
        }
        cfg
    }

    fn from_map(obj: &Map<String, Value>) -> Self {
        let def = Self::default();
        Self {
            hover_focus: obj.get("hover_focus").and_then(Value::as_bool).unwrap_or(def.hover_focus),
            hover_delay_ms: obj
                .get("hover_delay_ms")
                .and_then(value_u32)
                .map(|ms| ms.clamp(0, 2000))
                .unwrap_or(def.hover_delay_ms),
            hover_raise: obj.get("hover_raise").and_then(Value::as_bool).unwrap_or(def.hover_raise),
            ignore_fast_pass: obj
                .get("ignore_fast_pass")
                .and_then(Value::as_bool)
                .unwrap_or(def.ignore_fast_pass),
            keep_focus_on_popovers: obj
                .get("keep_focus_on_popovers")
                .and_then(Value::as_bool)
                .unwrap_or(def.keep_focus_on_popovers),
            warp_on_open: obj.get("warp_on_open").and_then(Value::as_bool).unwrap_or(def.warp_on_open),
            clamp_topbar_ceiling: obj
                .get("clamp_topbar_ceiling")
                .and_then(Value::as_bool)
                .unwrap_or(def.clamp_topbar_ceiling),
            default_floating: obj
                .get("default_floating")
                .and_then(Value::as_bool)
                .unwrap_or(def.default_floating),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "hover_focus": self.hover_focus,
            "hover_delay_ms": self.hover_delay_ms,
            "hover_raise": self.hover_raise,
            "ignore_fast_pass": self.ignore_fast_pass,
            "keep_focus_on_popovers": self.keep_focus_on_popovers,
            "warp_on_open": self.warp_on_open,
            "clamp_topbar_ceiling": self.clamp_topbar_ceiling,
            "default_floating": self.default_floating,
        })
    }

    pub fn save(&self, store: &mut Store) {
        if let Err(e) = store.set(FOCUS_KEY, self.to_json()) {
            log::warn!("hypr_studio: save focus failed: {e}");
        }
        let payload = if self.hover_raise { b"1\n" } else { b"0\n" };
        if let Err(e) = crate::store::write_atomic(&hover_raise_state_path(), payload) {
            log::warn!("hypr_studio: sync hypr-hover-raise failed: {e}");
        }
    }

    fn lua_statements(&self) -> Vec<String> {
        let hf = lua_bool(self.hover_focus);
        let delay = self.hover_delay_ms.clamp(0, 2000);
        let hr = lua_bool(self.hover_raise);
        let ifp = lua_bool(self.ignore_fast_pass);
        let kfop = lua_bool(self.keep_focus_on_popovers);
        let woo = lua_bool(self.warp_on_open);
        let clamp = lua_bool(self.clamp_topbar_ceiling);
        let flt = lua_bool(self.default_floating);

        vec![
            format!(
                "if FocusRaise and FocusRaise.apply then FocusRaise.apply({{ hover_focus = {hf}, hover_delay_ms = {delay}, hover_raise = {hr}, ignore_fast_pass = {ifp}, keep_focus_on_popovers = {kfop}, warp_on_open = {woo} }}) end"
            ),
            format!(
                "if hl.get_config(\"plugin.lume_winanim.enabled\") ~= nil then hl.config({{ plugin = {{ lume_winanim = {{ clamp_topbar_ceiling = {clamp} }} }} }}) end"
            ),
            format!(
                "hl.window_rule({{ name = \"float-by-default\", match = {{ class = \".*\" }}, float = {flt} }})"
            ),
        ]
    }

    pub fn to_lua(&self) -> String {
        let mut out = String::from("-- Focus & Window Behavior\n");
        out.push_str(&self.lua_statements().join("\n"));
        out
    }

    pub fn lua_eval_snippet(&self) -> String {
        self.lua_statements().join("; ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutOverride {
    pub id: String,
    pub category: String,
    pub title: String,
    pub original_keys: String,
    pub keys: String,
    pub action: String,
    pub custom: bool,
}

impl ShortcutOverride {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "category": self.category,
            "title": self.title,
            "original_keys": self.original_keys,
            "keys": self.keys,
            "action": self.action,
            "custom": self.custom,
        })
    }

    fn from_value(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let id = obj.get("id")?.as_str()?.to_string();
        let category = obj.get("category").and_then(Value::as_str).unwrap_or("custom").to_string();
        let title = obj.get("title").and_then(Value::as_str).unwrap_or("").to_string();
        let original_keys = obj.get("original_keys").and_then(Value::as_str).unwrap_or("").to_string();
        let keys = obj.get("keys").and_then(Value::as_str).unwrap_or("").to_string();
        let action = obj.get("action").and_then(Value::as_str).unwrap_or("").to_string();
        let custom = obj.get("custom").and_then(Value::as_bool).unwrap_or(false);
        Some(Self { id, category, title, original_keys, keys, action, custom })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutOverrides {
    pub items: Vec<ShortcutOverride>,
}

impl ShortcutOverrides {
    pub fn load(store: &Store) -> Self {
        let Some(v) = store.get(SHORTCUTS_KEY) else {
            return Self::default();
        };
        Self::from_value(v)
    }

    fn from_value(v: &Value) -> Self {
        let arr = v
            .as_array()
            .or_else(|| v.as_object().and_then(|o| o.get("items")).and_then(Value::as_array));
        let items = arr
            .map(|list| list.iter().filter_map(ShortcutOverride::from_value).collect())
            .unwrap_or_default();
        Self { items }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "items": self.items.iter().map(ShortcutOverride::to_json).collect::<Vec<_>>(),
        })
    }

    pub fn save(&self, store: &mut Store) {
        if let Err(e) = store.set(SHORTCUTS_KEY, self.to_json()) {
            log::warn!("hypr_studio: save shortcuts failed: {e}");
        }
    }

    pub fn to_lua(&self) -> String {
        let mut lines = Vec::new();
        for item in &self.items {
            if !item.custom && item.keys == item.original_keys {
                continue;
            }
            let new_k = normalize_hypr_keys(&item.keys);
            if new_k.is_empty() || item.action.trim().is_empty() {
                continue;
            }
            let Some(target) = action_to_lua_target(&item.action) else {
                log::warn!("hypr_studio: rejected unsafe shortcut action {:?}", item.action);
                continue;
            };
            if !item.custom
                && !item.original_keys.trim().is_empty()
                && item.original_keys != item.keys
            {
                let old_k = normalize_hypr_keys(&item.original_keys);
                lines.push(format!(
                    "if hl.unbind then pcall(hl.unbind, {}) end",
                    lua_string(&old_k)
                ));
            }
            let desc = if item.title.trim().is_empty() { &item.action } else { &item.title };
            lines.push(format!(
                "hl.bind({}, {}, {{ description = {} }})",
                lua_string(&new_k),
                target,
                lua_string(desc.trim())
            ));
        }
        if lines.is_empty() {
            return String::new();
        }
        let mut out = String::from("-- Shortcut Overrides\n");
        out.push_str(&lines.join("\n"));
        out
    }
}

pub fn overrides_lua_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/hypr/config/gui_overrides.lua")
}

/// Path to the live motion config file watched by `lume-comp`:
/// `$XDG_CONFIG_HOME/lumeos/motion.json` (fallback `~/.config/lumeos/motion.json`).
pub fn lume_motion_config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("lumeos/motion.json");
    }
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/lumeos/motion.json")
}

/// Atomically writes `cfg` as pretty JSON to `path` (temp file + sync + rename).
pub fn save_lume_motion_config_to(
    path: &std::path::Path,
    cfg: &MotionConfig,
) -> std::io::Result<()> {
    let mut text = serde_json::to_string_pretty(&cfg.to_json())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    text.push('\n');
    crate::store::write_atomic(path, text.as_bytes())
}

/// Atomically writes `cfg` to `$XDG_CONFIG_HOME/lumeos/motion.json`
/// (fallback `~/.config/lumeos/motion.json`) so `lume-comp` hot-reloads live.
pub fn save_lume_motion_config(cfg: &MotionConfig) -> std::io::Result<()> {
    save_lume_motion_config_to(&lume_motion_config_path(), cfg)
}

pub fn write_gui_overrides(
    motion: &MotionConfig,
    focus: &FocusConfig,
    shortcuts: &ShortcutOverrides,
) -> std::io::Result<()> {
    let mut out = String::new();
    out.push_str("-- Auto-generated by lume-settings (Hyprland Studio).\n");
    out.push_str("-- Loaded at the end of hyprland.lua via pcall(require, \"config.gui_overrides\").\n\n");
    out.push_str(&motion.to_lua());
    out.push_str("\n\n");
    out.push_str(&focus.to_lua());
    let sc = shortcuts.to_lua();
    if !sc.trim().is_empty() {
        out.push_str("\n\n");
        out.push_str(&sc);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    crate::store::write_atomic(&overrides_lua_path(), out.as_bytes())
}

// ---- helpers -------------------------------------------------------------

fn value_u32(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| v.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f.round() as u32))
}

fn lua_bool(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn normalize_hypr_keys(keys: &str) -> String {
    let parts: Vec<String> = keys
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|tok| match tok.to_ascii_lowercase().as_str() {
            "super" | "meta" | "win" | "mod4" => "SUPER".to_string(),
            "shift" => "SHIFT".to_string(),
            "alt" | "mod1" => "ALT".to_string(),
            "ctrl" | "control" => "CONTROL".to_string(),
            _ => tok.to_string(),
        })
        .collect();
    parts.join(" + ")
}

fn is_lua_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parses a single- or double-quoted Lua string literal at the start of `input`,
/// returning `(unescaped_value, remaining_slice)`. Rejects unescaped newlines
/// and control characters.
fn parse_lua_quoted_string(input: &str) -> Option<(String, &str)> {
    let mut chars = input.char_indices();
    let (_, quote) = chars.next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut value = String::new();
    let mut escaped = false;
    for (idx, ch) in chars {
        if escaped {
            match ch {
                '\\' => value.push('\\'),
                '"' => value.push('"'),
                '\'' => value.push('\''),
                't' => value.push('\t'),
                'n' | 'r' => value.push(' '),
                _ => return None,
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return Some((value, &input[idx + ch.len_utf8()..]));
        } else if ch.is_control() {
            return None;
        } else {
            value.push(ch);
        }
    }
    None
}

/// Parses a single Lua literal value (string, bool, or finite number) and
/// returns its safely canonicalized representation alongside the remaining input.
fn parse_lua_literal(input: &str) -> Option<(String, &str)> {
    let rest = input.trim_start();
    if rest.starts_with('"') || rest.starts_with('\'') {
        let (val, tail) = parse_lua_quoted_string(rest)?;
        return Some((lua_string(&val), tail));
    }
    let token_end = rest
        .find(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | '}' | ')'))
        .unwrap_or(rest.len());
    let token = &rest[..token_end];
    let tail = &rest[token_end..];
    match token {
        "true" | "false" => Some((token.to_string(), tail)),
        _ => {
            if token.is_empty() {
                return None;
            }
            let num_body = token.strip_prefix('-').unwrap_or(token);
            let mut dot_seen = false;
            let mut digit_seen = false;
            for ch in num_body.chars() {
                if ch.is_ascii_digit() {
                    digit_seen = true;
                } else if ch == '.' && !dot_seen {
                    dot_seen = true;
                } else {
                    return None;
                }
            }
            if !digit_seen || num_body.ends_with('.') || num_body.starts_with('.') {
                return None;
            }
            Some((token.to_string(), tail))
        }
    }
}

/// Validates and reconstructs a safe single `hl.dsp.<path>(<literal-args>)` call.
/// Rejects arbitrary Lua statements, comments, extra calls, operators, or
/// unvalidated expressions so untrusted shortcut strings cannot inject Lua.
fn parse_safe_hl_dsp(expr: &str) -> Option<String> {
    if expr.chars().any(char::is_control) {
        return None;
    }
    let after_prefix = expr.strip_prefix("hl.dsp.")?;
    let open_paren = after_prefix.find('(')?;
    let path_raw = after_prefix[..open_paren].trim_end();
    if path_raw.is_empty() || !path_raw.split('.').all(is_lua_ident) {
        return None;
    }
    let rest = after_prefix[open_paren + 1..].trim_start();
    if let Some(after_close) = rest.strip_prefix(')') {
        return after_close.trim().is_empty().then(|| format!("hl.dsp.{path_raw}()"));
    }
    if rest.starts_with('"') || rest.starts_with('\'') {
        let (val, tail) = parse_lua_quoted_string(rest)?;
        let tail = tail.trim_start();
        let after_close = tail.strip_prefix(')')?;
        return after_close
            .trim()
            .is_empty()
            .then(|| format!("hl.dsp.{path_raw}({})", lua_string(&val)));
    }
    if let Some(mut cur) = rest.strip_prefix('{') {
        let mut fields = Vec::new();
        loop {
            cur = cur.trim_start();
            if let Some(after_brace) = cur.strip_prefix('}') {
                let after_close = after_brace.trim_start().strip_prefix(')')?;
                if !after_close.trim().is_empty() {
                    return None;
                }
                return Some(if fields.is_empty() {
                    format!("hl.dsp.{path_raw}({{}})")
                } else {
                    format!("hl.dsp.{path_raw}({{ {} }})", fields.join(", "))
                });
            }
            let eq = cur.find('=')?;
            let key = cur[..eq].trim();
            if !is_lua_ident(key) {
                return None;
            }
            let (val_lua, tail) = parse_lua_literal(&cur[eq + 1..])?;
            fields.push(format!("{key} = {val_lua}"));
            cur = tail.trim_start();
            if let Some(next) = cur.strip_prefix(',') {
                cur = next;
            } else if !cur.starts_with('}') {
                return None;
            }
        }
    }
    None
}

fn action_to_lua_target(action: &str) -> Option<String> {
    let trimmed = action.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed {
        "killactive" => Some("hl.dsp.window.close()".to_string()),
        "togglefloating" => Some("FloatToggle or hl.dsp.window.float({ action = \"toggle\" })".to_string()),
        "fullscreen" => Some("hl.dsp.window.fullscreen()".to_string()),
        "lume:minimize" => Some("MinimizeWindow or hl.dsp.workspace.toggle_special()".to_string()),
        "FocusRaise.toggleHover()" | "FocusRaise.toggleHover" => {
            Some("(FocusRaise and FocusRaise.toggleHover) or function() end".to_string())
        }
        "workspace +1" => Some("hl.dsp.focus({ workspace = \"r+1\" })".to_string()),
        "workspace -1" => Some("hl.dsp.focus({ workspace = \"r-1\" })".to_string()),
        _ if trimmed.starts_with("hl.dsp.") => parse_safe_hl_dsp(trimmed),
        _ => Some(format!("hl.dsp.exec_cmd({})", lua_string(trimmed))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_solve_matches_analytical_inversion() {
        let s = SpringConfig { settle_ms: 180.0, bounce_pct: 4.8 };
        let (k, c, zeta, wn) = s.solve();
        assert!((zeta - 0.695).abs() < 0.02, "zeta={zeta}");
        assert!((wn - 32.0).abs() < 1.0, "wn={wn}");
        assert!((980..=1060).contains(&k), "k={k}");
        assert!((42..=46).contains(&c), "c={c}");

        // Zero bounce -> critically damped (zeta = 0.99)
        let crit = SpringConfig { settle_ms: 120.0, bounce_pct: 0.0 };
        let (ck, cc, czeta, _) = crit.solve();
        assert!((czeta - 0.99).abs() < 1e-4);
        assert!(ck > k);
        assert!(cc > c);
    }

    #[test]
    fn cubic_bezier_endpoints_and_overshoot() {
        let linear = [0.0, 0.0, 1.0, 1.0];
        assert_eq!(cubic_bezier(linear, 0.0), 0.0);
        assert!((cubic_bezier(linear, 0.5) - 0.5).abs() < 1e-4);
        assert_eq!(cubic_bezier(linear, 1.0), 1.0);

        let overshoot = CURVE_PRESETS[0].1;
        let peak = (0..=100)
            .map(|i| cubic_bezier(overshoot, i as f32 / 100.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.01, "expected overshoot > 1.01, got {peak}");
    }

    #[test]
    fn eval_spring_starts_at_zero_overshoots_and_settles_at_one() {
        let (k, c, _, _) = SpringConfig { settle_ms: 180.0, bounce_pct: 4.8 }.solve();
        assert_eq!(eval_spring(0.0, k, c), 0.0);
        let peak = (1..=300)
            .map(|ms| eval_spring(ms as f32 / 1000.0, k, c))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.03 && peak < 1.08, "peak={peak}");
        let settled = eval_spring(0.5, k, c);
        assert!((settled - 1.0).abs() < 0.005, "settled={settled}");

        // Critically damped never overshoots 1.0
        let (ck, cc, _, _) = SpringConfig { settle_ms: 180.0, bounce_pct: 0.0 }.solve();
        let cpeak = (1..=300)
            .map(|ms| eval_spring(ms as f32 / 1000.0, ck, cc))
            .fold(0.0_f32, f32::max);
        assert!(cpeak <= 1.001, "crit peak={cpeak}");
    }

    #[test]
    fn motion_json_roundtrip_and_presets() {
        let dir = std::env::temp_dir().join(format!("lume-hypr-studio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        let mut store = Store::open(&path);
        store.allow_create();

        let elastic = MotionConfig::from_preset(MotionPreset::Elastic);
        elastic.save(&mut store);
        let reloaded = MotionConfig::load(&store);
        assert_eq!(reloaded, elastic);

        let reduced = MotionConfig::from_preset(MotionPreset::Reduced);
        assert!(!reduced.enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn minimize_style_json_roundtrip_and_display() {
        let expected = [
            (MinimizeStyle::Genie, "genie", "Genie", true),
            (MinimizeStyle::Scale, "scale", "Scale", false),
            (MinimizeStyle::Suck, "suck", "Suck", true),
            (MinimizeStyle::Slide, "slide", "Slide", false),
            (MinimizeStyle::Fade, "fade", "Fade", false),
        ];
        assert_eq!(MinimizeStyle::ALL.len(), expected.len());
        assert_eq!(MinimizeStyle::default(), MinimizeStyle::Genie);

        for (style, wire, label, uses_mesh) in expected {
            assert_eq!(style.as_str(), wire);
            assert_eq!(style.to_string(), label);
            assert_eq!(style.uses_mesh(), uses_mesh);
            assert!(!style.description().is_empty());
            assert_eq!(MinimizeStyle::from_str_name(wire), Some(style));
            assert_eq!(wire.parse::<MinimizeStyle>().unwrap(), style);

            let mut cfg = MotionConfig::default();
            cfg.genie.style = style;
            let val = cfg.to_json();
            assert_eq!(val["genie"]["style"], wire);
            let parsed = MotionConfig::from_json(&val);
            assert_eq!(parsed.genie.style, style);
            assert_eq!(parsed, cfg);
        }
    }

    #[test]
    fn genie_config_backward_compat_without_style() {
        let legacy = json!({
            "enabled": true,
            "global_speed": 1.25,
            "genie": {
                "duration_ms": 340,
                "curve": 0.65,
                "grid": 24
            }
        });
        let parsed = MotionConfig::from_json(&legacy);
        assert_eq!(parsed.genie.style, MinimizeStyle::Genie);
        assert_eq!(parsed.genie.duration_ms, 340);
        assert!((parsed.genie.curve - 0.65).abs() < 1e-5);
        assert_eq!(parsed.genie.grid, 24);

        let unknown = json!({
            "genie": {
                "style": "future_warp",
                "duration_ms": 200
            }
        });
        let parsed_unknown = MotionConfig::from_json(&unknown);
        assert_eq!(parsed_unknown.genie.style, MinimizeStyle::Genie);
        assert_eq!(parsed_unknown.genie.duration_ms, 200);
    }

    #[test]
    fn save_lume_motion_config_writes_valid_atomic_json() {
        let dir = std::env::temp_dir().join(format!("lume-motion-json-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("lumeos/motion.json");

        let mut cfg = MotionConfig::from_preset(MotionPreset::MacosSmooth);
        cfg.genie.style = MinimizeStyle::Suck;
        cfg.genie.duration_ms = 340;
        cfg.genie.curve = 0.65;
        cfg.genie.grid = 32;

        save_lume_motion_config_to(&path, &cfg).expect("atomic write should succeed");

        let raw = std::fs::read_to_string(&path).expect("motion.json should exist");
        let parsed_val: Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_eq!(parsed_val["enabled"], true);
        assert_eq!(parsed_val["genie"]["style"], "suck");
        assert_eq!(parsed_val["genie"]["duration_ms"], 340);
        assert_eq!(parsed_val["genie"]["grid"], 32);
        assert!(parsed_val["open"]["pts"].is_array());
        assert!(parsed_val["spring"]["settle_ms"].is_number());

        let reloaded = MotionConfig::from_json(&parsed_val);
        assert_eq!(reloaded, cfg);

        // Ensure no leftover temporary files remain next to motion.json.
        let entries: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["motion.json".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn focus_json_roundtrip() {
        let cfg = FocusConfig {
            hover_focus: false,
            hover_delay_ms: 350,
            hover_raise: false,
            ignore_fast_pass: false,
            keep_focus_on_popovers: true,
            warp_on_open: false,
            clamp_topbar_ceiling: false,
            default_floating: false,
        };
        let v = cfg.to_json();
        let back = FocusConfig::from_map(v.as_object().unwrap());
        assert_eq!(back, cfg);
    }

    #[test]
    fn shortcuts_json_roundtrip_and_lua_generation() {
        let dir = std::env::temp_dir().join(format!("lume-hypr-sc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        let mut store = Store::open(&path);
        store.allow_create();

        let overrides = ShortcutOverrides {
            items: vec![
                ShortcutOverride {
                    id: "close".into(),
                    category: "windows".into(),
                    title: "Close Active Window".into(),
                    original_keys: "Super + Q".into(),
                    keys: "Super + W".into(),
                    action: "killactive".into(),
                    custom: false,
                },
                ShortcutOverride {
                    id: "unchanged".into(),
                    category: "apps".into(),
                    title: "Open Terminal".into(),
                    original_keys: "Super + Return".into(),
                    keys: "Super + Return".into(),
                    action: "lume-term".into(),
                    custom: false,
                },
                ShortcutOverride {
                    id: "custom1".into(),
                    category: "custom".into(),
                    title: "My \"Script\"".into(),
                    original_keys: String::new(),
                    keys: "Super + Ctrl + K".into(),
                    action: "notify-send \"hi\"".into(),
                    custom: true,
                },
            ],
        };
        overrides.save(&mut store);
        let loaded = ShortcutOverrides::load(&store);
        assert_eq!(loaded, overrides);

        let lua = overrides.to_lua();
        assert!(lua.contains("hl.unbind"));
        assert!(lua.contains("\"SUPER + Q\""));
        assert!(lua.contains("\"SUPER + W\""));
        assert!(lua.contains("hl.dsp.window.close()"));
        assert!(lua.contains("\"SUPER + CONTROL + K\""));
        assert!(!lua.contains("lume-term"), "unchanged shortcut should not emit override");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lua_generation_guards_plugin_and_focus_raise() {
        let m = MotionConfig::default();
        let mlua = m.to_lua();
        assert!(mlua.contains("hl.curve(\"guiMoveSpring\""));
        assert!(mlua.contains("dampening ="));
        assert!(mlua.contains("if hl.get_config(\"plugin.lume_winanim.enabled\") ~= nil then"));
        let meval = m.lua_eval_snippet();
        assert!(!meval.contains('\n'));
        assert!(!meval.contains("--"));

        let f = FocusConfig::default();
        let flua = f.to_lua();
        assert!(flua.contains("if FocusRaise and FocusRaise.apply then FocusRaise.apply("));
        assert!(flua.contains("clamp_topbar_ceiling = true"));
        assert!(flua.contains("float-by-default"));
        let feval = f.lua_eval_snippet();
        assert!(!feval.contains('\n'));
        assert!(!feval.contains("--"));
    }

    #[test]
    fn shortcuts_to_lua_rejects_and_escapes_lua_injection() {
        let overrides = ShortcutOverrides {
            items: vec![
                // Valid hl.dsp.* calls must still pass through cleanly.
                ShortcutOverride {
                    id: "valid_table".into(),
                    category: "windows".into(),
                    title: "Fullscreen".into(),
                    original_keys: String::new(),
                    keys: "Super + D".into(),
                    action: "hl.dsp.window.fullscreen({ mode = 1, keep = true })".into(),
                    custom: true,
                },
                ShortcutOverride {
                    id: "valid_str".into(),
                    category: "shell".into(),
                    title: "Notifs".into(),
                    original_keys: String::new(),
                    keys: "Super + N".into(),
                    action: "hl.dsp.global(\"lume:notifcenter-toggle\")".into(),
                    custom: true,
                },
                // Malicious hl.dsp.* payloads attempting statement breakout / Lua eval.
                ShortcutOverride {
                    id: "inject_semi".into(),
                    category: "custom".into(),
                    title: "Evil 1".into(),
                    original_keys: "Super + Q".into(),
                    keys: "Super + Z".into(),
                    action: "hl.dsp.window.close()); os.execute(\"id\"); --".into(),
                    custom: false,
                },
                ShortcutOverride {
                    id: "inject_table_call".into(),
                    category: "custom".into(),
                    title: "Evil 2".into(),
                    original_keys: String::new(),
                    keys: "Super + Y".into(),
                    action: "hl.dsp.focus({ workspace = os.execute(\"id\") })".into(),
                    custom: true,
                },
                ShortcutOverride {
                    id: "inject_newline".into(),
                    category: "custom".into(),
                    title: "Evil 3".into(),
                    original_keys: String::new(),
                    keys: "Super + U".into(),
                    action: "hl.dsp.window.close()\nos.execute(\"pwn\")".into(),
                    custom: true,
                },
                ShortcutOverride {
                    id: "inject_concat".into(),
                    category: "custom".into(),
                    title: "Evil 4".into(),
                    original_keys: String::new(),
                    keys: "Super + I".into(),
                    action: "hl.dsp.exec_cmd(\"a\" .. os.execute(\"id\"))".into(),
                    custom: true,
                },
                // Untrusted custom command with quotes/newlines must be safely escaped.
                ShortcutOverride {
                    id: "cmd_escape".into(),
                    category: "custom".into(),
                    title: "Cmd \"with\"\nbreak".into(),
                    original_keys: String::new(),
                    keys: "Super + \"); os.execute(\"pwn".into(),
                    action: "echo \"hello\"\nos.execute('pwn')".into(),
                    custom: true,
                },
            ],
        };

        let lua = overrides.to_lua();
        assert!(lua.contains("hl.dsp.window.fullscreen({ mode = 1, keep = true })"));
        assert!(lua.contains("hl.dsp.global(\"lume:notifcenter-toggle\")"));
        assert!(!lua.contains("os.execute(\"id\")"), "injected hl.dsp statements must be rejected: {lua}");
        assert!(!lua.contains("os.execute(\"pwn\")"), "injected newline statements must be rejected: {lua}");
        assert!(!lua.contains("hl.unbind"), "rejected override must not emit unbind: {lua}");
        // Escaped custom command must live inside a single quoted hl.dsp.exec_cmd(...) line.
        assert!(lua.contains(r#"hl.dsp.exec_cmd("echo \"hello\" os.execute('pwn')")"#), "got: {lua}");
        assert!(lua.contains(r#"description = "Cmd \"with\" break""#), "got: {lua}");
        // Every non-header line must be a single `hl.bind(...)` call.
        for line in lua.lines().skip(1) {
            assert!(line.starts_with("hl.bind(") && line.ends_with(')'), "unexpected line: {line}");
        }
    }
}
