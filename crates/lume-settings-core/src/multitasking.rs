//! Settings → Multitasking: Hyprland workspace/layout/scratchpad options
//! and the `pinned_apps` list of `settings.json`.
//!
//! Like `MultitaskingPage.qml`, the five Hyprland options are read over the
//! compositor socket (`j/getoption`) and applied live (`eval hl.config(...)`)
//! without editing Hyprland's config files. Pinned window classes are stored
//! in `settings.json` (`pinned_apps`) so `~/.config/hypr/config/pinned.lua`
//! builds their window rules on Hyprland reload, followed by an `eval` pass
//! to pin or unpin windows of that class that are already open.

use serde_json::{Map, Value};

use crate::hypr_input::{eval_request, lua_bool, parse_option_bool, parse_option_float, parse_option_int};

/// Top-level `settings.json` object storing sparse Multitasking overrides.
pub const SETTINGS_KEY: &str = "hypr_layout";

pub const DEFAULT_WORKSPACE_LIMIT: i64 = 10;
pub const WORKSPACE_LIMIT_MIN: i64 = 1;
pub const WORKSPACE_LIMIT_MAX: i64 = 20;
pub const DEFAULT_DIM_SPECIAL: f64 = 0.3;
pub const PINNED_APPS_KEY: &str = "pinned_apps";

/// `dwindle:force_split` options in `MultitaskingPage.qml`'s order (index = value).
pub const FORCE_SPLIT_LABELS: [&str; 4] = ["Mouse position", "Left", "Right", "None"];

/// What the Multitasking page reads from Hyprland.
#[derive(Debug, Clone, PartialEq)]
pub struct MultitaskingState {
    pub workspace_limit: i64,
    pub workspace_swipe: bool,
    pub preserve_split: bool,
    pub force_split: usize,
    pub dim_special: f64,
    pub open_classes: Vec<String>,
}

impl Default for MultitaskingState {
    fn default() -> Self {
        Self {
            workspace_limit: DEFAULT_WORKSPACE_LIMIT,
            workspace_swipe: false,
            preserve_split: true,
            force_split: 0,
            dim_special: DEFAULT_DIM_SPECIAL,
            open_classes: Vec::new(),
        }
    }
}

// ---- j/getoption and j/clients parsing -----------------------------------

pub fn parse_workspace_limit(json: &str) -> Option<i64> {
    parse_option_int(json).filter(|&n| n > 0)
}

pub fn parse_bool_option(json: &str) -> Option<bool> {
    parse_option_bool(json)
}

pub fn parse_force_split(json: &str) -> Option<usize> {
    parse_option_int(json)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&i| i < FORCE_SPLIT_LABELS.len())
}

pub fn parse_dim_special(json: &str) -> Option<f64> {
    parse_option_float(json).filter(|v| v.is_finite())
}

/// Distinct non-empty window classes from `j/clients` whose `mapped` is not
/// explicitly `false`, sorted case-insensitively (`MultitaskingPage.qml`).
pub fn parse_open_classes(clients_json: &str) -> Vec<String> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(clients_json) else {
        return Vec::new();
    };
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        let Some(cls) = item.get("class").and_then(Value::as_str) else { continue };
        if cls.is_empty() {
            continue;
        }
        if item.get("mapped").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        if !seen.iter().any(|s| s == cls) {
            seen.push(cls.to_string());
        }
    }
    seen.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    seen
}

// ---- clamping, formatting and pin list -----------------------------------

pub fn clamp_workspace_limit(v: f32) -> i64 {
    (v.round() as i64).clamp(WORKSPACE_LIMIT_MIN, WORKSPACE_LIMIT_MAX)
}

/// Converts `decoration:dim_special` (0.0..=1.0) to integer percent (0..=100).
pub fn dim_special_percent(v: f64) -> i64 {
    if !v.is_finite() {
        return (DEFAULT_DIM_SPECIAL * 100.0).round() as i64;
    }
    ((v * 100.0).round() as i64).clamp(0, 100)
}

/// Converts a stepper percentage (0..=100) to `decoration:dim_special` (0.0..=1.0).
pub fn dim_special_from_percent(pct: f32) -> f64 {
    if !pct.is_finite() {
        return DEFAULT_DIM_SPECIAL;
    }
    (pct.round() as i64).clamp(0, 100) as f64 / 100.0
}

/// Formats `dim_special` as a clean Lua number literal ("0", "0.05", "0.3", "1").
pub fn format_dim_special(v: f64) -> String {
    let pct = dim_special_percent(v);
    if pct == 0 {
        "0".to_string()
    } else if pct == 100 {
        "1".to_string()
    } else if pct % 10 == 0 {
        format!("0.{}", pct / 10)
    } else {
        format!("0.{pct:02}")
    }
}

/// Saved `pinned_apps` first (preserving their order), followed by any
/// currently open window classes not already in the list.
pub fn pin_candidates(pinned: &[String], open_classes: &[String]) -> Vec<String> {
    let mut out = pinned.to_vec();
    for cls in open_classes {
        if !cls.is_empty() && !out.iter().any(|p| p == cls) {
            out.push(cls.clone());
        }
    }
    out
}

/// Returns the updated `pinned_apps` list after setting `cls` to `want`.
pub fn set_pinned(pinned: &[String], cls: &str, want: bool) -> Vec<String> {
    if cls.is_empty() {
        return pinned.to_vec();
    }
    let mut out = pinned.to_vec();
    if want {
        if !out.iter().any(|c| c == cls) {
            out.push(cls.to_string());
        }
    } else {
        out.retain(|c| c != cls);
    }
    out
}

// ---- Hyprland socket requests --------------------------------------------

pub fn eval_workspace_limit(limit: i64) -> String {
    let clamped = limit.clamp(WORKSPACE_LIMIT_MIN, WORKSPACE_LIMIT_MAX);
    eval_request(&["misc"], "workspace_limit", &clamped.to_string())
}

pub fn eval_workspace_swipe(on: bool) -> String {
    eval_request(&["gestures"], "workspace_swipe", lua_bool(on))
}

pub fn eval_preserve_split(on: bool) -> String {
    eval_request(&["dwindle"], "preserve_split", lua_bool(on))
}

pub fn eval_force_split(index: usize) -> String {
    let clamped = index.min(FORCE_SPLIT_LABELS.len() - 1);
    eval_request(&["dwindle"], "force_split", &clamped.to_string())
}

pub fn eval_dim_special(v: f64) -> String {
    eval_request(&["decoration"], "dim_special", &format_dim_special(v))
}

fn value_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))
}

/// Builds a single `eval hl.config({...})` for all sparse Multitasking
/// overrides stored in `settings.json` (`hypr_layout`).
/// Returns `None` when no valid override is present.
pub fn eval_overrides(stored: &Map<String, Value>) -> Option<String> {
    let mut tables = Vec::new();

    if let Some(limit) = stored.get("workspaceLimit").and_then(value_i64) {
        let clamped = limit.clamp(WORKSPACE_LIMIT_MIN, WORKSPACE_LIMIT_MAX);
        tables.push(format!("misc={{workspace_limit={clamped}}}"));
    }
    if let Some(on) = stored.get("workspaceSwipe").and_then(Value::as_bool) {
        tables.push(format!("gestures={{workspace_swipe={}}}", lua_bool(on)));
    }

    let mut dwindle = Vec::new();
    if let Some(on) = stored.get("preserveSplit").and_then(Value::as_bool) {
        dwindle.push(format!("preserve_split={}", lua_bool(on)));
    }
    if let Some(force) = stored.get("forceSplit").and_then(value_i64)
        && let Ok(idx) = usize::try_from(force)
        && idx < FORCE_SPLIT_LABELS.len()
    {
        dwindle.push(format!("force_split={idx}"));
    }
    if !dwindle.is_empty() {
        tables.push(format!("dwindle={{{}}}", dwindle.join(",")));
    }

    if let Some(dim) = stored.get("dimSpecial").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        tables.push(format!("decoration={{dim_special={}}}", format_dim_special(dim)));
    }

    if tables.is_empty() {
        return None;
    }
    Some(format!("eval hl.config({{{}}})", tables.join(",")))
}

fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Lua code to pin (floating first if needed) or unpin already-open windows
/// of `cls` (`MultitaskingPage.qml`'s `applyPinTimer`).
pub fn pin_eval_lua(cls: &str, want: bool) -> String {
    let quoted = lua_string(cls);
    let body = if want {
        "if not w.pinned then \
         if not w.floating then hl.dispatch(hl.dsp.window.float({ action = 'enable', window = sel })) end \
         hl.dispatch(hl.dsp.window.pin({ window = sel })) end "
    } else {
        "if w.pinned then hl.dispatch(hl.dsp.window.pin({ window = sel })) end "
    };
    format!(
        "for _, w in ipairs(hl.get_windows()) do \
         if w.class == {quoted} then \
         local sel = 'address:' .. w.address \
         {body}\
         end end"
    )
}

/// Socket request (`eval ...`) for pinning/unpinning open windows of `cls`,
/// run after `reload` so `pinned.lua` has already rebuilt its window rules.
pub fn pin_eval_request(cls: &str, want: bool) -> String {
    format!("eval {}", pin_eval_lua(cls, want))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_getoption_responses() {
        assert_eq!(parse_workspace_limit(r#"{"option":"misc:workspace_limit","int":12,"set":true}"#), Some(12));
        assert_eq!(parse_workspace_limit(r#"{"option":"misc:workspace_limit","int":0,"set":false}"#), None);
        assert_eq!(parse_workspace_limit("no such option"), None);

        assert_eq!(parse_bool_option(r#"{"option":"dwindle:preserve_split","bool":true,"set":true}"#), Some(true));
        assert_eq!(parse_bool_option(r#"{"option":"gestures:workspace_swipe","int":0}"#), Some(false));
        assert_eq!(parse_bool_option("no such option"), None);

        assert_eq!(parse_force_split(r#"{"option":"dwindle:force_split","int":2,"set":true}"#), Some(2));
        assert_eq!(parse_force_split(r#"{"option":"dwindle:force_split","int":4,"set":true}"#), None);
        assert_eq!(parse_force_split(r#"{"option":"dwindle:force_split","int":-1,"set":true}"#), None);

        assert_eq!(parse_dim_special(r#"{"option":"decoration:dim_special","float":0.300000,"set":true}"#), Some(0.3));
        assert_eq!(parse_dim_special("no such option"), None);
    }

    #[test]
    fn parses_open_classes_from_clients_json() {
        let json = r#"[
            {"address":"0x1","class":"mpv","mapped":true},
            {"address":"0x2","class":"Firefox","mapped":true},
            {"address":"0x3","class":"mpv","mapped":true},
            {"address":"0x4","class":"hidden-app","mapped":false},
            {"address":"0x5","class":"","mapped":true},
            {"address":"0x6","class":null,"mapped":true},
            {"address":"0x7","class":"Alacritty"}
        ]"#;
        assert_eq!(parse_open_classes(json), vec!["Alacritty", "Firefox", "mpv"]);
        assert!(parse_open_classes("not json").is_empty());
    }

    #[test]
    fn pin_candidates_and_updates() {
        let pinned = vec!["mpv".to_string(), "discord".to_string()];
        let open = vec!["Alacritty".to_string(), "mpv".to_string(), "firefox".to_string()];
        assert_eq!(pin_candidates(&pinned, &open), vec!["mpv", "discord", "Alacritty", "firefox"]);

        assert_eq!(set_pinned(&pinned, "firefox", true), vec!["mpv", "discord", "firefox"]);
        assert_eq!(set_pinned(&pinned, "mpv", true), vec!["mpv", "discord"]);
        assert_eq!(set_pinned(&pinned, "mpv", false), vec!["discord"]);
        assert_eq!(set_pinned(&pinned, "", true), vec!["mpv", "discord"]);
    }

    #[test]
    fn dim_special_formatting_and_clamping() {
        assert_eq!(format_dim_special(0.0), "0");
        assert_eq!(format_dim_special(0.05), "0.05");
        assert_eq!(format_dim_special(0.3), "0.3");
        assert_eq!(format_dim_special(0.35), "0.35");
        assert_eq!(format_dim_special(1.0), "1");
        assert_eq!(format_dim_special(-0.5), "0");
        assert_eq!(format_dim_special(1.5), "1");

        for pct in 0..=100 {
            let v = dim_special_from_percent(pct as f32);
            assert_eq!(dim_special_percent(v), pct);
        }
        assert_eq!(clamp_workspace_limit(0.0), 1);
        assert_eq!(clamp_workspace_limit(25.0), 20);
        assert_eq!(clamp_workspace_limit(10.4), 10);
    }

    #[test]
    fn builds_exact_eval_requests() {
        assert_eq!(eval_workspace_limit(10), "eval hl.config({misc={workspace_limit=10}})");
        assert_eq!(eval_workspace_swipe(true), "eval hl.config({gestures={workspace_swipe=true}})");
        assert_eq!(eval_preserve_split(false), "eval hl.config({dwindle={preserve_split=false}})");
        assert_eq!(eval_force_split(2), "eval hl.config({dwindle={force_split=2}})");
        assert_eq!(eval_dim_special(0.3), "eval hl.config({decoration={dim_special=0.3}})");

        let pin = pin_eval_request(r#"org.foo."Bar""#, true);
        assert_eq!(
            pin,
            r#"eval for _, w in ipairs(hl.get_windows()) do if w.class == "org.foo.\"Bar\"" then local sel = 'address:' .. w.address if not w.pinned then if not w.floating then hl.dispatch(hl.dsp.window.float({ action = 'enable', window = sel })) end hl.dispatch(hl.dsp.window.pin({ window = sel })) end end end"#
        );
        let unpin = pin_eval_request("mpv", false);
        assert_eq!(
            unpin,
            r#"eval for _, w in ipairs(hl.get_windows()) do if w.class == "mpv" then local sel = 'address:' .. w.address if w.pinned then hl.dispatch(hl.dsp.window.pin({ window = sel })) end end end"#
        );
    }

    #[test]
    fn eval_overrides_builds_sparse_layout_config() {
        use serde_json::json;

        assert_eq!(eval_overrides(&Map::new()), None);

        let mut single = Map::new();
        single.insert("preserveSplit".into(), json!(false));
        assert_eq!(eval_overrides(&single).as_deref(), Some("eval hl.config({dwindle={preserve_split=false}})"));

        let mut all = Map::new();
        all.insert("workspaceLimit".into(), json!(14));
        all.insert("workspaceSwipe".into(), json!(true));
        all.insert("preserveSplit".into(), json!(true));
        all.insert("forceSplit".into(), json!(2));
        all.insert("dimSpecial".into(), json!(0.45));
        assert_eq!(
            eval_overrides(&all).as_deref(),
            Some(
                "eval hl.config({misc={workspace_limit=14},gestures={workspace_swipe=true},dwindle={preserve_split=true,force_split=2},decoration={dim_special=0.45}})"
            )
        );
    }
}
