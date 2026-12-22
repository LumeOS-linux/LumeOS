//! Settings → Window Decorations: the port of the QML shell's
//! services/HyprDecorations.qml as the Settings app runs it, plus the
//! page's border colours and per-app opacity exceptions.
//!
//! Overrides are SPARSE: settings.json `hypr_decorations` holds only the
//! keys the user touched; the rest keeps coming from decorations.lua. The
//! values shown are the compositor's (`j/getoption`). A change applies at
//! once in ONE `eval hl.config({...})`; the shell's own copy re-applies the
//! stored overrides on every Hyprland reload.

use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Color,
    Bool,
}

pub struct Spec {
    pub key: &'static str,
    /// getoption path.
    pub path: &'static str,
    /// hl.config table path.
    pub lua: &'static [&'static str],
    pub kind: Kind,
}

pub const SPECS: [Spec; 8] = [
    Spec { key: "gapsIn", path: "general:gaps_in", lua: &["general", "gaps_in"], kind: Kind::Int },
    Spec { key: "gapsOut", path: "general:gaps_out", lua: &["general", "gaps_out"], kind: Kind::Int },
    Spec { key: "borderSize", path: "general:border_size", lua: &["general", "border_size"], kind: Kind::Int },
    Spec { key: "rounding", path: "decoration:rounding", lua: &["decoration", "rounding"], kind: Kind::Int },
    Spec { key: "activeOpacity", path: "decoration:active_opacity", lua: &["decoration", "active_opacity"], kind: Kind::Float },
    Spec {
        key: "inactiveOpacity",
        path: "decoration:inactive_opacity",
        lua: &["decoration", "inactive_opacity"],
        kind: Kind::Float,
    },
    Spec { key: "shadowColor", path: "decoration:shadow:color", lua: &["decoration", "shadow", "color"], kind: Kind::Color },
    Spec { key: "shadowEnabled", path: "decoration:shadow:enabled", lua: &["decoration", "shadow", "enabled"], kind: Kind::Bool },
];

pub fn spec(key: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == key)
}

/// Dark mode applies a black shadow, `DARK_SHADOW_BOOST` times stronger,
/// and its inactive colour at `DARK_INACTIVE_RATIO` of that.
pub const DARK_SHADOW_BOOST: f64 = 2.15;
pub const DARK_INACTIVE_RATIO: f64 = 0.55;
/// decorations.lua's `color_inactive`, re-emitted in light mode.
pub const LIGHT_INACTIVE_SHADOW: &str = "00000022";

/// The shadow strength nobody has changed, see [`Current::shadow_focused`].
pub const DEFAULT_SHADOW_STRENGTH: i64 = 50;

/// The effective values (the compositor's, with the override echo on top).
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    pub gaps_in: i64,
    pub gaps_out: i64,
    pub border_size: i64,
    pub rounding: i64,
    pub active_opacity: f64,
    pub inactive_opacity: f64,
    /// "rrggbbaa".
    pub shadow_color: String,
    pub shadow_enabled: bool,
    /// How strong the shadow of the focused window is on `lume-comp`, 0..100:
    /// [`DEFAULT_SHADOW_STRENGTH`] is the compositor's own, 100 twice as opaque.
    /// Nothing to do with the alpha of `shadow_color`, which is Hyprland's.
    pub shadow_focused: i64,
    /// The same for the other windows.
    pub shadow_unfocused: i64,
    /// Native LumeOS server-side window titlebar (macOS traffic-light SSD).
    pub ssd_enabled: bool,
}

impl Default for Current {
    fn default() -> Self {
        Current {
            gaps_in: 3,
            gaps_out: 8,
            border_size: 2,
            rounding: 14,
            active_opacity: 1.0,
            inactive_opacity: 0.95,
            shadow_color: "1a1a1aff".into(),
            shadow_enabled: true,
            shadow_focused: DEFAULT_SHADOW_STRENGTH,
            shadow_unfocused: DEFAULT_SHADOW_STRENGTH,
            ssd_enabled: true,
        }
    }
}

/// A stored shadow strength, within 0..100.
fn shadow_strength(v: &Value) -> Option<i64> {
    v.as_f64().filter(|v| v.is_finite()).map(|v| v.round().clamp(0.0, 100.0) as i64)
}

fn is_color(s: &str) -> bool {
    s.len() == 8 && s.chars().all(|c| c.is_ascii_hexdigit())
}

impl Current {
    pub fn set(&mut self, key: &str, v: &Value) {
        let int = || v.as_f64().map(|f| f.round() as i64);
        match key {
            "gapsIn" => self.gaps_in = int().unwrap_or(self.gaps_in),
            "gapsOut" => self.gaps_out = int().unwrap_or(self.gaps_out),
            "borderSize" => self.border_size = int().unwrap_or(self.border_size),
            "rounding" => self.rounding = int().unwrap_or(self.rounding),
            "activeOpacity" => self.active_opacity = v.as_f64().unwrap_or(self.active_opacity),
            "inactiveOpacity" => self.inactive_opacity = v.as_f64().unwrap_or(self.inactive_opacity),
            "shadowColor" => {
                if let Some(s) = v.as_str().filter(|s| is_color(s)) {
                    self.shadow_color = s.to_lowercase();
                }
            }
            "shadowEnabled" => self.shadow_enabled = v.as_bool().unwrap_or(self.shadow_enabled),
            "shadowFocused" => self.shadow_focused = shadow_strength(v).unwrap_or(self.shadow_focused),
            "shadowUnfocused" => self.shadow_unfocused = shadow_strength(v).unwrap_or(self.shadow_unfocused),
            "ssdEnabled" => self.ssd_enabled = v.as_bool().unwrap_or(self.ssd_enabled),
            _ => {}
        }
    }

    /// Hydrates a [`Current`] directly from sparse `settings.json` overrides
    /// (used on `lume-comp` where no Hyprland `j/getoption` queries exist).
    pub fn from_overrides(merged: &Map<String, Value>) -> Self {
        let mut c = Self::default();
        for (k, v) in merged {
            c.set(k, v);
        }
        c
    }

    /// Shadow intensity: the colour's alpha, 0..100.
    pub fn shadow_intensity(&self) -> i64 {
        let a = u8::from_str_radix(&self.shadow_color[6..8], 16).unwrap_or(255);
        (a as f64 / 255.0 * 100.0).round() as i64
    }

    /// One getoption answer (`j/getoption <path>`) into the echo. A colour
    /// comes as a gradient "AARRGGBB 0deg"; with an override stored, the
    /// stored colour stays (the compositor holds the dark-mode boost).
    pub fn read_option(&mut self, json: &str, merged: &Map<String, Value>) {
        let Ok(obj) = serde_json::from_str::<Value>(json) else { return };
        let Some(spec) = obj.get("option").and_then(Value::as_str).and_then(|p| SPECS.iter().find(|s| s.path == p)) else {
            return;
        };
        match spec.kind {
            Kind::Color => {
                if let Some(s) = merged.get(spec.key).and_then(Value::as_str).filter(|s| is_color(s)) {
                    self.shadow_color = s.to_lowercase();
                    return;
                }
                let g = obj.get("gradient").and_then(Value::as_str).and_then(|g| g.split_whitespace().next()).unwrap_or("");
                if is_color(g) {
                    self.shadow_color = format!("{}{}", &g[2..8], &g[0..2]).to_lowercase();
                }
            }
            Kind::Bool => {
                if let Some(b) = obj.get("bool").and_then(Value::as_bool) {
                    self.shadow_enabled = b;
                } else if let Some(i) = obj.get("int").and_then(Value::as_i64) {
                    self.shadow_enabled = i != 0;
                }
            }
            Kind::Int | Kind::Float => {
                // gaps are "css gap data": {"css": "3 3 3 3"}; the page edits all four.
                let v = obj
                    .get("css")
                    .and_then(Value::as_str)
                    .and_then(|c| c.split_whitespace().next()?.parse::<f64>().ok())
                    .or_else(|| obj.get("int").and_then(Value::as_f64))
                    .or_else(|| obj.get("float").and_then(Value::as_f64));
                if let Some(v) = v {
                    self.set(spec.key, &json!(v));
                }
            }
        }
    }
}

/// The value a key is stored and applied as (ints rounded, floats to 3 places).
pub fn normalize(key: &str, v: Value) -> Value {
    if matches!(key, "shadowFocused" | "shadowUnfocused") {
        return json!(shadow_strength(&v).unwrap_or(DEFAULT_SHADOW_STRENGTH));
    }
    match spec(key).map(|s| s.kind) {
        Some(Kind::Int) => json!(v.as_f64().unwrap_or(0.0).round() as i64),
        Some(Kind::Float) => json!((v.as_f64().unwrap_or(1.0) * 1000.0).round() / 1000.0),
        _ => v,
    }
}

fn hex2(n: f64) -> String {
    format!("{:02x}", n.round().clamp(0.0, 255.0) as u8)
}

/// The colour with its alpha set from an intensity 0..100.
pub fn with_intensity(color: &str, pct: i64) -> String {
    let rgb = if is_color(color) { &color[..6] } else { "1a1a1a" };
    format!("{rgb}{}", hex2(pct as f64 / 100.0 * 255.0))
}

/// The applied (active, inactive) shadow colours for a stored one.
pub fn shadow_colors(stored: &str, dark: bool) -> (String, String) {
    if !dark {
        return (stored.to_string(), LIGHT_INACTIVE_SHADOW.to_string());
    }
    let a = u8::from_str_radix(&stored[6..8], 16).unwrap_or(255) as f64 * DARK_SHADOW_BOOST;
    (format!("000000{}", hex2(a)), format!("000000{}", hex2(a.min(255.0) * DARK_INACTIVE_RATIO)))
}

fn lua_value(kind: Kind, v: &Value) -> Option<String> {
    Some(match kind {
        Kind::Int => format!("{}", v.as_f64()?.round() as i64),
        Kind::Float => format!("{:.3}", v.as_f64()?),
        Kind::Color => format!("\"rgba({})\"", v.as_str().filter(|s| is_color(s))?),
        Kind::Bool => v.as_bool()?.to_string(),
    })
}

/// A nested Lua table built in insertion order.
#[derive(Default)]
struct Tree(Vec<(String, Node)>);

enum Node {
    Leaf(String),
    Table(Tree),
}

impl Tree {
    fn insert(&mut self, path: &[&str], value: String) {
        let (head, rest) = (path[0], &path[1..]);
        if rest.is_empty() {
            self.0.push((head.to_string(), Node::Leaf(value)));
            return;
        }
        let i = match self.0.iter().position(|(k, n)| k == head && matches!(n, Node::Table(_))) {
            Some(i) => i,
            None => {
                self.0.push((head.to_string(), Node::Table(Tree::default())));
                self.0.len() - 1
            }
        };
        if let Node::Table(t) = &mut self.0[i].1 {
            t.insert(rest, value);
        }
    }

    fn lua(&self) -> String {
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|(k, n)| match n {
                Node::Leaf(v) => format!("{k}={v}"),
                Node::Table(t) => format!("{k}={}", t.lua()),
            })
            .collect();
        format!("{{{}}}", parts.join(","))
    }
}

/// Converts sparse `hypr_decorations` overrides from `settings.json` into a
/// native `lume-comp` [`lume_wm::WmAction::SetDecorations`] action when any
/// supported field is present.
pub fn set_decorations_action(merged: &Map<String, Value>) -> Option<lume_wm::WmAction> {
    let rounding = merged
        .get("rounding")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.round().clamp(0.0, 40.0) as u8);
    let border_size = merged
        .get("borderSize")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(|v| v.round().clamp(0.0, 10.0) as u8);
    let shadow = merged.get("shadowEnabled").and_then(Value::as_bool);
    let strength = |key: &str| merged.get(key).and_then(shadow_strength).map(|v| v as u8);
    let shadow_focused = strength("shadowFocused");
    let shadow_unfocused = strength("shadowUnfocused");
    let ssd_enabled = merged.get("ssdEnabled").and_then(Value::as_bool);

    if rounding.is_none()
        && border_size.is_none()
        && shadow.is_none()
        && shadow_focused.is_none()
        && shadow_unfocused.is_none()
        && ssd_enabled.is_none()
    {
        return None;
    }

    Some(lume_wm::WmAction::SetDecorations {
        rounding,
        border_size,
        shadow,
        shadow_focused,
        shadow_unfocused,
        ssd_enabled,
    })
}

/// The socket request applying `merged` (the overrides), or None when
/// there is nothing to apply. `active_opacity` replaces the stored value
/// (the Super+W mode's 1.0) when Some.
pub fn eval_request(merged: &Map<String, Value>, dark: bool, active_opacity: Option<f64>) -> Option<String> {
    let mut tree = Tree::default();
    let mut any = false;
    for spec in &SPECS {
        let mut v = merged.get(spec.key).cloned();
        if spec.key == "activeOpacity"
            && let Some(o) = active_opacity
        {
            v = Some(json!(o));
        }
        let Some(mut v) = v.filter(|v| !v.is_null()) else { continue };
        if spec.kind == Kind::Color
            && let Some(s) = v.as_str().filter(|s| is_color(s))
        {
            let (active, inactive) = shadow_colors(&s.to_lowercase(), dark);
            tree.insert(&["decoration", "shadow", "color_inactive"], format!("\"rgba({inactive})\""));
            v = json!(active);
        }
        if let Some(lit) = lua_value(spec.kind, &v) {
            tree.insert(spec.lua, lit);
            any = true;
        }
    }
    any.then(|| format!("eval hl.config({})", tree.lua()))
}

// ---- the Super+W mode mirror --------------------------------------------

/// `$XDG_RUNTIME_DIR/lumeos-opaque-<signature>.json`, written by the
/// shell: whether the focused window is forced opaque right now.
pub fn opaque_mode_active() -> bool {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_else(|_| "unknown".into());
    let path = format!("{dir}/lumeos-opaque-{sig}.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|d| d.get("active") == Some(&Value::Bool(true)))
}

// ---- border colours -------------------------------------------------------

pub const BORDER_ROLES: [&str; 3] = ["active1", "active2", "inactive"];

fn default_border(mode: &str, role: &str) -> &'static str {
    match (mode, role) {
        ("light", "active1") => "#00aa84",
        ("light", "active2") => "#007d6f",
        ("light", _) => "#b8c0d0",
        ("dark", "active1") => "#82dccc",
        ("dark", "active2") => "#007d6f",
        _ => "#798bb2",
    }
}

/// settings.json `border_colors`, or the shell's defaults.
pub fn border_colors(stored: Option<&Value>) -> Value {
    match stored {
        Some(v) if v.is_object() => v.clone(),
        _ => json!({
            "light": { "active1": "#00aa84", "active2": "#007d6f", "inactive": "#b8c0d0" },
            "dark":  { "active1": "#82dccc", "active2": "#007d6f", "inactive": "#798bb2" }
        }),
    }
}

pub fn border_hex(colors: &Value, mode: &str, role: &str) -> String {
    colors
        .get(mode)
        .and_then(|m| m.get(role))
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| default_border(mode, role).into())
}

/// `colors` with `roles` of `mode` set to `hex`.
pub fn with_border(colors: &Value, mode: &str, roles: &[&str], hex: &str) -> Value {
    let mut c = colors.clone();
    if !c.is_object() {
        c = json!({});
    }
    let m = c.as_object_mut().unwrap().entry(mode).or_insert_with(|| json!({}));
    if !m.is_object() {
        *m = json!({});
    }
    for r in roles {
        m.as_object_mut().unwrap().insert(r.to_string(), json!(hex));
    }
    c
}

/// "#rrggbb" from user text ("82dccc", "#82DCCC"), or None.
pub fn parse_hex(s: &str) -> Option<String> {
    let h = s.trim().trim_start_matches('#');
    (h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", h.to_lowercase()))
}

// ---- opacity exceptions ---------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Exception {
    pub class: String,
    pub active: f64,
    pub inactive: f64,
}

fn clamp_opacity(v: f64) -> f64 {
    (v.clamp(0.5, 1.0) * 100.0).round() / 100.0
}

/// settings.json `opacity_exceptions`, or the shell's default list.
pub fn exceptions(stored: Option<&Value>) -> Vec<Exception> {
    let Some(arr) = stored.and_then(Value::as_array) else {
        return ["firefox", "mpv", "fl_2026.exe"]
            .iter()
            .map(|c| Exception { class: c.to_string(), active: 1.0, inactive: 1.0 })
            .collect();
    };
    arr.iter()
        .filter_map(|e| {
            let class = e.get("class")?.as_str().filter(|c| !c.is_empty())?.to_string();
            Some(Exception {
                class,
                active: e.get("active").and_then(Value::as_f64).unwrap_or(1.0),
                inactive: e.get("inactive").and_then(Value::as_f64).unwrap_or(1.0),
            })
        })
        .collect()
}

/// The apps with a part that is glass in lume-comp (a sidebar, the Monitor's
/// toolbar, or what stands in for a phone's screen), by their opacity
/// exception: its class and what the Settings call it.
pub const SIDEBARS: [(&str, &str); 4] = [
    ("org.lumeos.Files", "Files sidebar"),
    ("org.lumeos.Settings", "Settings sidebar"),
    ("org.lumeos.Monitor", "Monitor toolbar"),
    ("org.lumeos.Mirror", "Phone Mirroring"),
];

/// How opaque the sidebar of `class` is, focused and not: its exception, else
/// what the stored `hypr_decorations` say of every window.
pub fn sidebar_opacity(list: &[Exception], stored: &Map<String, Value>, class: &str) -> (f64, f64) {
    let (active, inactive) = match list.iter().find(|e| e.class == class) {
        Some(e) => (e.active, e.inactive),
        None => {
            let every = |key: &str| stored.get(key).and_then(Value::as_f64).unwrap_or(1.0);
            (every("activeOpacity"), every("inactiveOpacity"))
        }
    };
    (clamp_opacity(active), clamp_opacity(inactive))
}

pub fn exceptions_value(list: &[Exception]) -> Value {
    Value::Array(list.iter().map(|e| json!({ "class": e.class, "active": e.active, "inactive": e.inactive })).collect())
}

/// Adds or updates one exception; returns the Lua statement applying it
/// (a function opacity_exceptions.lua defines).
pub fn set_exception(list: &mut Vec<Exception>, class: &str, active: f64, inactive: f64) -> String {
    let e = Exception { class: class.to_string(), active: clamp_opacity(active), inactive: clamp_opacity(inactive) };
    let stmt = format!("OpacityException({},{:.2},{:.2})", json!(class), e.active, e.inactive);
    match list.iter_mut().find(|x| x.class == class) {
        Some(x) => *x = e,
        None => list.push(e),
    }
    stmt
}

pub fn remove_exception(list: &mut Vec<Exception>, class: &str) -> String {
    list.retain(|x| x.class != class);
    format!("OpacityExceptionClear({})", json!(class))
}

/// The open windows' classes, sorted, from `j/clients`.
pub fn open_classes(json: &str) -> Vec<String> {
    let Ok(Value::Array(clients)) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let mut seen: Vec<String> = Vec::new();
    for c in &clients {
        if c.get("mapped") == Some(&Value::Bool(false)) {
            continue;
        }
        if let Some(cls) = c.get("class").and_then(Value::as_str).filter(|s| !s.is_empty())
            && !seen.iter().any(|s| s == cls)
        {
            seen.push(cls.to_string());
        }
    }
    seen.sort_by_key(|s| s.to_lowercase());
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sidebar_is_as_opaque_as_its_exception_says() {
        let mut every = Map::new();
        every.insert("activeOpacity".into(), json!(0.9));
        let list = [Exception { class: "org.lumeos.Files".into(), active: 0.7, inactive: 0.2 }];
        assert_eq!(sidebar_opacity(&list, &every, "org.lumeos.Files"), (0.7, 0.5));
        assert_eq!(sidebar_opacity(&list, &every, "org.lumeos.Settings"), (0.9, 1.0));
        assert_eq!(sidebar_opacity(&[], &Map::new(), "org.lumeos.Files"), (1.0, 1.0));
    }

    #[test]
    fn one_eval_with_dark_shadow() {
        let mut m = Map::new();
        m.insert("gapsIn".into(), json!(5));
        m.insert("activeOpacity".into(), json!(0.9));
        m.insert("shadowColor".into(), json!("1a1a1a59"));
        let light = eval_request(&m, false, None).unwrap();
        assert_eq!(
            light,
            "eval hl.config({general={gaps_in=5},decoration={active_opacity=0.900,shadow={color_inactive=\"rgba(00000022)\",color=\"rgba(1a1a1a59)\"}}})"
        );
        let dark = eval_request(&m, true, Some(1.0)).unwrap();
        // 0x59 = 89; 89 * 2.15 = 191.35 -> bf; 191.35 * 0.55 = 105.2 -> 69.
        assert!(dark.contains("active_opacity=1.000"));
        assert!(dark.contains("color=\"rgba(000000bf)\""));
        assert!(dark.contains("color_inactive=\"rgba(00000069)\""));
        assert_eq!(eval_request(&Map::new(), false, None), None);
    }

    #[test]
    fn reads_getoption_answers() {
        let mut c = Current::default();
        let none = Map::new();
        c.read_option(r#"{"option":"general:gaps_in","css":"6 6 6 6","set":true}"#, &none);
        c.read_option(r#"{"option":"decoration:inactive_opacity","float":0.88}"#, &none);
        c.read_option(r#"{"option":"decoration:shadow:color","gradient":"771a1a1a 0deg"}"#, &none);
        c.read_option(r#"{"option":"decoration:shadow:enabled","int":1}"#, &none);
        assert_eq!(c.gaps_in, 6);
        assert_eq!(c.inactive_opacity, 0.88);
        assert_eq!(c.shadow_color, "1a1a1a77");
        assert!(c.shadow_enabled);
        let mut stored = Map::new();
        stored.insert("shadowColor".into(), json!("1A1A1A59"));
        c.read_option(r#"{"option":"decoration:shadow:color","gradient":"bf000000 0deg"}"#, &stored);
        assert_eq!(c.shadow_color, "1a1a1a59");
        assert_eq!(c.shadow_intensity(), 35);
        assert_eq!(with_intensity("1a1a1a59", 100), "1a1a1aff");
    }

    #[test]
    fn exceptions_and_borders() {
        let mut list = exceptions(None);
        assert_eq!(list.len(), 3);
        assert_eq!(set_exception(&mut list, "kitty", 0.666, 2.0), "OpacityException(\"kitty\",0.67,1.00)");
        assert_eq!(list.last().unwrap().active, 0.67);
        set_exception(&mut list, "kitty", 0.2, 0.9);
        assert_eq!(list.last().unwrap().active, 0.5);
        assert_eq!(remove_exception(&mut list, "mpv"), "OpacityExceptionClear(\"mpv\")");
        assert_eq!(list.len(), 3);
        let b = with_border(&border_colors(None), "dark", &["active1", "active2"], "#ffffff");
        assert_eq!(border_hex(&b, "dark", "active2"), "#ffffff");
        assert_eq!(border_hex(&b, "light", "active1"), "#00aa84");
        assert_eq!(parse_hex(" 82DCCC "), Some("#82dccc".into()));
        assert_eq!(parse_hex("#82dc"), None);
        let classes = open_classes(r#"[{"class":"kitty"},{"class":"Firefox"},{"class":"kitty"},{"class":"x","mapped":false}]"#);
        assert_eq!(classes, vec!["Firefox", "kitty"]);
    }

    #[test]
    fn lume_comp_set_decorations_mapping() {
        assert_eq!(set_decorations_action(&Map::new()), None);

        let mut m = Map::new();
        m.insert("rounding".into(), json!(16));
        m.insert("borderSize".into(), json!(1));
        m.insert("shadowEnabled".into(), json!(false));
        m.insert("ssdEnabled".into(), json!(false));
        assert_eq!(
            set_decorations_action(&m),
            Some(lume_wm::WmAction::SetDecorations {
                rounding: Some(16),
                border_size: Some(1),
                shadow: Some(false),
                shadow_focused: None,
                shadow_unfocused: None,
                ssd_enabled: Some(false),
            })
        );

        let c = Current::from_overrides(&m);
        assert_eq!(c.rounding, 16);
        assert_eq!(c.border_size, 1);
        assert!(!c.shadow_enabled);
        assert!(!c.ssd_enabled);
        assert_eq!((c.shadow_focused, c.shadow_unfocused), (50, 50));
    }

    #[test]
    fn shadow_strengths_are_keys_of_their_own() {
        let strengths = |m: &Map<String, Value>| match set_decorations_action(m) {
            Some(lume_wm::WmAction::SetDecorations { shadow_focused, shadow_unfocused, .. }) => {
                Some((shadow_focused, shadow_unfocused))
            }
            _ => None,
        };
        // What Hyprland's intensity has left behind says nothing about them.
        let mut m = Map::new();
        m.insert("shadowColor".into(), json!("1a1a1a4d"));
        assert_eq!(strengths(&m), None);
        let c = Current::from_overrides(&m);
        assert_eq!((c.shadow_focused, c.shadow_unfocused), (50, 50));

        // One of them alone is enough for a message.
        m.insert("shadowFocused".into(), normalize("shadowFocused", json!(75.0)));
        assert_eq!(m["shadowFocused"], json!(75));
        assert_eq!(strengths(&m), Some((Some(75), None)));
        m.insert("shadowUnfocused".into(), json!(0));
        assert_eq!(strengths(&m), Some((Some(75), Some(0))));
        let c = Current::from_overrides(&m);
        assert_eq!((c.shadow_focused, c.shadow_unfocused), (75, 0));

        // Whatever is in the file, what is sent is within the range.
        m.insert("shadowFocused".into(), json!(1000));
        m.insert("shadowUnfocused".into(), json!("strong"));
        assert_eq!(strengths(&m), Some((Some(100), None)));
        assert_eq!(normalize("shadowUnfocused", json!(-5)), json!(0));

        // Hyprland has no use for them.
        let only = Map::from_iter([("shadowFocused".to_string(), json!(80))]);
        assert_eq!(eval_request(&only, false, None), None);
    }
}
