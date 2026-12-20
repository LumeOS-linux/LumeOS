//! Settings → Keyboard and Mouse & Touchpad: Hyprland's `input` options.
//!
//! Like KeyboardPage.qml and MousePage.qml, nothing is written to the
//! Hyprland config: values are read from the compositor (`j/getoption`) and
//! applied live (`eval hl.config({input={...}})`). Only the keyboard layout
//! and variant are read from ~/.config/hypr/config/input.lua (the QML's
//! regex on that file), since a custom layout may not round-trip through
//! getoption.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

/// Top-level `settings.json` object storing sparse Keyboard & Mouse overrides.
pub const SETTINGS_KEY: &str = "hypr_input";

pub const REPEAT_RATE_MIN: i64 = 0;
pub const REPEAT_RATE_MAX: i64 = 100;
pub const REPEAT_DELAY_MIN: i64 = 200;
pub const REPEAT_DELAY_MAX: i64 = 1000;

/// Fallback XKB layouts (KeyboardPage.qml), when no rules file is found.
pub const FALLBACK_LAYOUTS: &[&str] =
    &["us", "br", "de", "fr", "gb", "es", "it", "ru", "jp", "no", "se", "dvorak", "colemak"];

/// Acceleration profiles in MousePage.qml's order.
pub const ACCEL_PROFILES: [&str; 2] = ["adaptive", "flat"];

pub fn input_lua_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/hypr/config/input.lua")
}

/// The first `key = "value"` of `src` outside a `--` comment (the QML's
/// `/kb_layout\s*=\s*"([^"]*)"/`, minus commented-out lines).
pub fn read_string(src: &str, key: &str) -> Option<String> {
    for line in src.lines() {
        let code = line.split("--").next().unwrap_or("");
        let mut rest = code;
        while let Some(i) = rest.find(key) {
            let before_ok = rest[..i].chars().last().is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            let after = rest[i + key.len()..].trim_start();
            if before_ok && let Some(v) = after.strip_prefix('=') {
                let v = v.trim_start();
                if let Some(q) = v.strip_prefix('"') {
                    return q.find('"').map(|end| q[..end].to_string());
                }
            }
            rest = &rest[i + key.len()..];
        }
    }
    None
}

// ---- j/getoption answers -------------------------------------------------

fn option(json: &str) -> Option<Value> {
    serde_json::from_str(json).ok()
}

pub fn parse_option_int(json: &str) -> Option<i64> {
    option(json)?.get("int").and_then(Value::as_i64)
}

pub fn parse_option_float(json: &str) -> Option<f64> {
    let v = option(json)?;
    v.get("float").and_then(Value::as_f64).or_else(|| v.get("int").and_then(Value::as_i64).map(|n| n as f64))
}

pub fn parse_option_bool(json: &str) -> Option<bool> {
    let v = option(json)?;
    v.get("bool").and_then(Value::as_bool).or_else(|| v.get("int").and_then(Value::as_i64).map(|n| n != 0))
}

pub fn parse_option_str(json: &str) -> Option<String> {
    option(json)?.get("str").and_then(Value::as_str).map(str::to_string)
}

// ---- eval ----------------------------------------------------------------

pub fn lua_bool(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

pub fn lua_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The socket request applying `key = literal` at `path` (["input"] or
/// ["input", "touchpad"]): `eval hl.config({input={touchpad={k=v}}})`.
pub fn eval_request(path: &[&str], key: &str, literal: &str) -> String {
    let mut expr = format!("{key}={literal}");
    for table in path.iter().rev() {
        expr = format!("{table}={{{expr}}}");
    }
    format!("eval hl.config({{{expr}}})")
}

pub fn eval_input(key: &str, literal: &str) -> String {
    eval_request(&["input"], key, literal)
}

pub fn eval_touchpad(key: &str, literal: &str) -> String {
    eval_request(&["input", "touchpad"], key, literal)
}

fn parse_lua_string_literal(literal: &str) -> Option<String> {
    let trimmed = literal.trim();
    let inner = trimmed.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn parse_lua_bool_literal(literal: &str) -> Option<bool> {
    match literal.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Converts a single input/touchpad key-literal pair into a native `lume-comp`
/// [`lume_wm::WmAction::SetInput`] action when supported.
pub fn set_input_action_from_kv(path: &[&str], key: &str, literal: &str) -> Option<lume_wm::WmAction> {
    let mut kb_layout = None;
    let mut kb_variant = None;
    let mut kb_model = None;
    let mut kb_options = None;
    let mut repeat_rate = None;
    let mut repeat_delay = None;
    let mut accel_profile = None;
    let mut accel_speed = None;
    let mut left_handed = None;
    let mut natural_scroll = None;
    let mut tap_to_click = None;
    let mut disable_while_typing = None;
    let mut scroll_factor = None;

    match (path, key) {
        (["input"], "kb_layout") => {
            kb_layout = parse_lua_string_literal(literal).filter(|s| !s.is_empty());
        }
        (["input"], "kb_variant") => {
            kb_variant = parse_lua_string_literal(literal);
        }
        (["input"], "kb_model") => {
            kb_model = parse_lua_string_literal(literal);
        }
        (["input"], "kb_options") => {
            kb_options = parse_lua_string_literal(literal);
        }
        (["input"], "repeat_rate") => {
            repeat_rate = literal
                .trim()
                .parse::<i64>()
                .ok()
                .map(|r| r.clamp(REPEAT_RATE_MIN, REPEAT_RATE_MAX) as u32);
        }
        (["input"], "repeat_delay") => {
            repeat_delay = literal
                .trim()
                .parse::<i64>()
                .ok()
                .map(|d| d.clamp(REPEAT_DELAY_MIN, REPEAT_DELAY_MAX) as u32);
        }
        (["input"], "accel_profile") => {
            accel_profile = parse_lua_string_literal(literal)
                .as_deref()
                .and_then(normalize_accel_profile)
                .map(str::to_string);
        }
        (["input"], "sensitivity") => {
            accel_speed = literal
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(round_sensitivity);
        }
        (["input"], "left_handed") => {
            left_handed = parse_lua_bool_literal(literal);
        }
        (["input", "touchpad"], "natural_scroll") => {
            natural_scroll = parse_lua_bool_literal(literal);
        }
        (["input", "touchpad"], "tap_to_click") => {
            tap_to_click = parse_lua_bool_literal(literal);
        }
        (["input", "touchpad"], "disable_while_typing") => {
            disable_while_typing = parse_lua_bool_literal(literal);
        }
        (["input", "touchpad"], "scroll_factor") | (["input"], "scroll_factor") => {
            scroll_factor = literal
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.0);
        }
        _ => return None,
    }

    if kb_layout.is_none()
        && kb_variant.is_none()
        && kb_model.is_none()
        && kb_options.is_none()
        && repeat_rate.is_none()
        && repeat_delay.is_none()
        && accel_profile.is_none()
        && accel_speed.is_none()
        && left_handed.is_none()
        && natural_scroll.is_none()
        && tap_to_click.is_none()
        && disable_while_typing.is_none()
        && scroll_factor.is_none()
    {
        return None;
    }

    Some(lume_wm::WmAction::SetInput {
        kb_layout,
        kb_variant,
        kb_model,
        kb_options,
        repeat_rate,
        repeat_delay,
        accel_profile,
        accel_speed,
        left_handed,
        natural_scroll,
        tap_to_click,
        disable_while_typing,
        scroll_factor,
    })
}

/// Converts sparse `hypr_input` overrides from `settings.json` into a
/// `lume-comp` [`lume_wm::WmAction::SetInput`] action when any supported
/// field is present.
pub fn set_input_action_from_overrides(stored: &Map<String, Value>) -> Option<lume_wm::WmAction> {
    let kb_layout = stored
        .get("kbLayout")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let kb_variant = stored
        .get("kbVariant")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(str::to_string);
    let kb_model = stored
        .get("kbModel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let kb_options = stored
        .get("kbOptions")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(str::to_string);
    let repeat_rate = stored
        .get("repeatRate")
        .and_then(value_i64)
        .map(|r| r.clamp(REPEAT_RATE_MIN, REPEAT_RATE_MAX) as u32);
    let repeat_delay = stored
        .get("repeatDelay")
        .and_then(value_i64)
        .map(|d| d.clamp(REPEAT_DELAY_MIN, REPEAT_DELAY_MAX) as u32);
    let accel_profile = stored
        .get("accelProfile")
        .and_then(Value::as_str)
        .and_then(normalize_accel_profile)
        .map(str::to_string);
    let accel_speed = stored
        .get("sensitivity")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .map(round_sensitivity);
    let left_handed = stored.get("leftHanded").and_then(Value::as_bool);
    let natural_scroll = stored.get("naturalScroll").and_then(Value::as_bool);
    let tap_to_click = stored.get("tapToClick").and_then(Value::as_bool);
    let disable_while_typing = stored.get("disableWhileTyping").and_then(Value::as_bool);
    let scroll_factor = stored
        .get("scrollFactor")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0);

    if kb_layout.is_none()
        && kb_variant.is_none()
        && kb_model.is_none()
        && kb_options.is_none()
        && repeat_rate.is_none()
        && repeat_delay.is_none()
        && accel_profile.is_none()
        && accel_speed.is_none()
        && left_handed.is_none()
        && natural_scroll.is_none()
        && tap_to_click.is_none()
        && disable_while_typing.is_none()
        && scroll_factor.is_none()
    {
        return None;
    }

    Some(lume_wm::WmAction::SetInput {
        kb_layout,
        kb_variant,
        kb_model,
        kb_options,
        repeat_rate,
        repeat_delay,
        accel_profile,
        accel_speed,
        left_handed,
        natural_scroll,
        tap_to_click,
        disable_while_typing,
        scroll_factor,
    })
}

/// Sends a live `SetInput` action to `lume-comp` synchronously.
pub fn send_lume_comp_input(action: lume_wm::WmAction) -> std::io::Result<()> {
    lume_wm::lume_comp::send_action_blocking(action)
}

/// Sends a live `SetInput` action to `lume-comp` asynchronously.
pub async fn send_lume_comp_input_async(action: lume_wm::WmAction) -> std::io::Result<()> {
    lume_wm::lume_comp::send_action(action).await
}

fn value_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))
}

/// Builds a single `eval hl.config({input={...}})` for all sparse Keyboard,
/// Mouse and Touchpad overrides stored in `settings.json` (`hypr_input`).
/// Returns `None` when no valid override is present.
pub fn eval_overrides(stored: &Map<String, Value>) -> Option<String> {

    let mut input = Vec::new();
    let mut touchpad = Vec::new();

    if let Some(s) = stored.get("kbLayout").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        input.push(format!("kb_layout={}", lua_string(s)));
    }
    if let Some(rate) = stored.get("repeatRate").and_then(value_i64) {
        input.push(format!("repeat_rate={}", rate.clamp(REPEAT_RATE_MIN, REPEAT_RATE_MAX)));
    }
    if let Some(delay) = stored.get("repeatDelay").and_then(value_i64) {
        input.push(format!("repeat_delay={}", delay.clamp(REPEAT_DELAY_MIN, REPEAT_DELAY_MAX)));
    }
    if let Some(on) = stored.get("numlockByDefault").and_then(Value::as_bool) {
        input.push(format!("numlock_by_default={}", lua_bool(on)));
    }
    if let Some(sens) = stored.get("sensitivity").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        input.push(format!("sensitivity={}", format_sensitivity(sens)));
    }
    if let Some(prof) = stored.get("accelProfile").and_then(Value::as_str).and_then(normalize_accel_profile) {
        input.push(format!("accel_profile={}", lua_string(prof)));
    }
    if let Some(on) = stored.get("leftHanded").and_then(Value::as_bool) {
        input.push(format!("left_handed={}", lua_bool(on)));
    }

    if let Some(on) = stored.get("tapToClick").and_then(Value::as_bool) {
        touchpad.push(format!("tap_to_click={}", lua_bool(on)));
    }
    if let Some(on) = stored.get("naturalScroll").and_then(Value::as_bool) {
        touchpad.push(format!("natural_scroll={}", lua_bool(on)));
    }
    if let Some(on) = stored.get("disableWhileTyping").and_then(Value::as_bool) {
        touchpad.push(format!("disable_while_typing={}", lua_bool(on)));
    }

    if !touchpad.is_empty() {
        input.push(format!("touchpad={{{}}}", touchpad.join(",")));
    }
    if input.is_empty() {
        return None;
    }
    Some(format!("eval hl.config({{input={{{}}}}})", input.join(",")))
}

// ---- keyboard layouts ----------------------------------------------------

/// Layout codes of the `! layout` section of an XKB rules .lst file.
pub fn parse_xkb_layouts_lst(raw: &str) -> Vec<String> {
    let mut in_layout = false;
    let mut out = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if let Some(section) = t.strip_prefix('!') {
            in_layout = section.trim() == "layout";
            continue;
        }
        if in_layout && let Some(code) = t.split_whitespace().next() {
            out.push(code.to_string());
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn fallback_layouts() -> Vec<String> {
    FALLBACK_LAYOUTS.iter().map(|s| s.to_string()).collect()
}

/// What `localectl list-x11-keymap-layouts` lists, from the XKB rules
/// file (no process); localectl, then the fallback list, when it is missing.
/// Always includes `"custom"` when a custom XKB symbols file is installed.
pub fn list_keyboard_layouts() -> Vec<String> {
    let mut list = Vec::new();
    for path in ["/usr/share/X11/xkb/rules/base.lst", "/usr/share/X11/xkb/rules/evdev.lst"] {
        if let Ok(raw) = std::fs::read_to_string(path) {
            list = parse_xkb_layouts_lst(&raw);
            if !list.is_empty() {
                break;
            }
        }
    }
    if list.is_empty()
        && let Ok(out) = Command::new("localectl").arg("list-x11-keymap-layouts").stdin(Stdio::null()).output()
        && out.status.success()
    {
        list = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        list.sort();
        list.dedup();
    }
    if list.is_empty() {
        list = fallback_layouts();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let has_custom = std::path::Path::new("/usr/share/X11/xkb/symbols/custom").exists()
        || (!home.is_empty() && PathBuf::from(&home).join(".config/xkb/symbols/custom").exists());
    if has_custom && !list.iter().any(|l| l == "custom") {
        list.insert(0, "custom".to_string());
    }
    list
}

/// The dropdown's options: `current` first when the list lacks it (a
/// custom layout).
pub fn layout_options(layouts: &[String], current: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(layouts.len() + 1);
    if !current.is_empty() && !layouts.iter().any(|l| l == current) {
        out.push(current.to_string());
    }
    out.extend(layouts.iter().cloned());
    out
}

// ---- mouse ---------------------------------------------------------------

/// What the Mouse & Touchpad page shows.
#[derive(Debug, Clone, PartialEq)]
pub struct MouseState {
    pub sensitivity: f64,
    pub accel_profile: String,
    pub left_handed: bool,
    pub has_touchpad: bool,
    pub tap_to_click: bool,
    pub natural_scroll: bool,
    pub disable_while_typing: bool,
}

impl Default for MouseState {
    fn default() -> Self {
        MouseState {
            sensitivity: 0.0,
            accel_profile: ACCEL_PROFILES[0].to_string(),
            left_handed: false,
            has_touchpad: false,
            tap_to_click: false,
            natural_scroll: false,
            disable_while_typing: false,
        }
    }
}

/// -1..1 in steps of 0.1, without a -0.
pub fn round_sensitivity(v: f64) -> f64 {
    let c = if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) };
    let r = (c * 10.0).round() / 10.0;
    if r == 0.0 { 0.0 } else { r }
}

/// "0", "0.3", "-0.7", "1" (MousePage.qml).
pub fn format_sensitivity(v: f64) -> String {
    let r = round_sensitivity(v);
    if (r - r.round()).abs() < 1e-9 { format!("{}", r.round() as i32) } else { format!("{r:.1}") }
}

/// Human-friendly display labels for [`ACCEL_PROFILES`].
pub const ACCEL_PROFILE_LABELS: [&str; 2] = ["Adaptive", "Flat"];

pub fn accel_profile_index(profile: &str) -> usize {
    ACCEL_PROFILES.iter().position(|p| *p == profile).unwrap_or(0)
}

pub fn normalize_accel_profile(profile: &str) -> Option<&'static str> {
    let lower = profile.trim().to_ascii_lowercase();
    ACCEL_PROFILES.iter().copied().find(|p| *p == lower)
}

pub fn has_touchpad_in_devices(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("touchpad") || lower.contains("synaptics")
}

/// A touchpad among the input devices (/proc/bus/input/devices, no process).
pub fn detect_touchpad() -> bool {
    std::fs::read_to_string("/proc/bus/input/devices").is_ok_and(|raw| has_touchpad_in_devices(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUA: &str = r#"-- Input configuration
hl.config({
    input = {
        -- kb_layout = "br",
        accel_profile = "flat",
        kb_layout  = "custom",
        kb_variant = "backslash_p",
        touchpad = { natural_scroll = true },
    },
})
"#;

    #[test]
    fn reads_layout_skipping_comments() {
        assert_eq!(read_string(LUA, "kb_layout").as_deref(), Some("custom"));
        assert_eq!(read_string(LUA, "kb_variant").as_deref(), Some("backslash_p"));
        assert_eq!(read_string(LUA, "layout"), None);
        assert_eq!(read_string("", "kb_layout"), None);
    }

    #[test]
    fn eval_requests() {
        assert_eq!(eval_input("repeat_rate", "25"), "eval hl.config({input={repeat_rate=25}})");
        assert_eq!(
            eval_touchpad("tap_to_click", lua_bool(true)),
            "eval hl.config({input={touchpad={tap_to_click=true}}})"
        );
        assert_eq!(lua_string("a\"b"), "\"a\\\"b\"");
    }

    #[test]
    fn getoption_answers() {
        assert_eq!(parse_option_int(r#"{"option":"input:repeat_rate","int":25,"set":true}"#), Some(25));
        assert_eq!(parse_option_float(r#"{"float":-0.3}"#), Some(-0.3));
        assert_eq!(parse_option_bool(r#"{"int":1}"#), Some(true));
        assert_eq!(parse_option_str(r#"{"str":"flat"}"#).as_deref(), Some("flat"));
        assert_eq!(parse_option_int("garbage"), None);
    }

    #[test]
    fn layouts_and_sensitivity() {
        let lst = "! model\n  pc104 Generic\n\n! layout\n  us English\n  br Portuguese\n\n! variant\n  abnt2 br: x\n";
        assert_eq!(parse_xkb_layouts_lst(lst), vec!["br", "us"]);
        let opts = layout_options(&["br".into(), "us".into()], "custom");
        assert_eq!(opts[0], "custom");
        assert_eq!(layout_options(&["br".into()], "br").len(), 1);
        assert_eq!(format_sensitivity(-0.04), "0");
        assert_eq!(format_sensitivity(0.33), "0.3");
        assert_eq!(format_sensitivity(1.4), "1");
        assert!(has_touchpad_in_devices("N: Name=\"SYNA7DB5:01 06CB:CD41 Touchpad\""));
    }

    #[test]
    fn eval_overrides_is_sparse_and_clamped() {
        use serde_json::json;

        assert_eq!(eval_overrides(&Map::new()), None);

        let mut bad = Map::new();
        bad.insert("kbLayout".into(), json!(""));
        bad.insert("accelProfile".into(), json!("turbo"));
        assert_eq!(eval_overrides(&bad), None);

        let mut stored = Map::new();
        stored.insert("kbLayout".into(), json!("br"));
        stored.insert("repeatRate".into(), json!(150));
        stored.insert("repeatDelay".into(), json!(100));
        stored.insert("numlockByDefault".into(), json!(true));
        stored.insert("sensitivity".into(), json!(-0.34));
        stored.insert("accelProfile".into(), json!("flat"));
        stored.insert("leftHanded".into(), json!(false));
        stored.insert("tapToClick".into(), json!(true));
        stored.insert("naturalScroll".into(), json!(true));
        stored.insert("disableWhileTyping".into(), json!(false));

        assert_eq!(
            eval_overrides(&stored).as_deref(),
            Some(
                "eval hl.config({input={kb_layout=\"br\",repeat_rate=100,repeat_delay=200,numlock_by_default=true,sensitivity=-0.3,accel_profile=\"flat\",left_handed=false,touchpad={tap_to_click=true,natural_scroll=true,disable_while_typing=false}}})"
            )
        );
    }

    #[test]
    fn lume_comp_set_input_mapping() {
        use serde_json::json;

        let empty = || lume_wm::WmAction::SetInput {
            kb_layout: None,
            kb_variant: None,
            kb_model: None,
            kb_options: None,
            repeat_rate: None,
            repeat_delay: None,
            accel_profile: None,
            accel_speed: None,
            left_handed: None,
            natural_scroll: None,
            tap_to_click: None,
            disable_while_typing: None,
            scroll_factor: None,
        };

        assert_eq!(
            set_input_action_from_kv(&["input"], "kb_layout", "\"br\""),
            Some(match empty() {
                lume_wm::WmAction::SetInput { .. } => lume_wm::WmAction::SetInput {
                    kb_layout: Some("br".into()),
                    kb_variant: None,
                    kb_model: None,
                    kb_options: None,
                    repeat_rate: None,
                    repeat_delay: None,
                    accel_profile: None,
                    accel_speed: None,
                    left_handed: None,
                    natural_scroll: None,
                    tap_to_click: None,
                    disable_while_typing: None,
                    scroll_factor: None,
                },
                _ => unreachable!(),
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input"], "kb_variant", "\"backslash_p\""),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: Some("backslash_p".into()),
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input"], "repeat_rate", "25"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: Some(25),
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input"], "repeat_delay", "450"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: Some(450),
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input"], "accel_profile", "\"flat\""),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: Some("flat".into()),
                accel_speed: None,
                left_handed: None,
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input"], "sensitivity", "-0.34"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: Some(-0.3),
                left_handed: None,
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input"], "left_handed", "true"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: Some(true),
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input", "touchpad"], "natural_scroll", "true"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: Some(true),
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input", "touchpad"], "tap_to_click", "false"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: None,
                tap_to_click: Some(false),
                disable_while_typing: None,
                scroll_factor: None,
            })
        );
        assert_eq!(
            set_input_action_from_kv(&["input", "touchpad"], "disable_while_typing", "true"),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: None,
                tap_to_click: None,
                disable_while_typing: Some(true),
                scroll_factor: None,
            })
        );

        let mut stored = Map::new();
        stored.insert("kbLayout".into(), json!("custom"));
        stored.insert("kbVariant".into(), json!("backslash_p"));
        stored.insert("kbModel".into(), json!("pc105"));
        stored.insert("kbOptions".into(), json!("compose:ralt"));
        stored.insert("repeatRate".into(), json!(35));
        stored.insert("repeatDelay".into(), json!(400));
        stored.insert("accelProfile".into(), json!("flat"));
        stored.insert("sensitivity".into(), json!(0.4));
        stored.insert("leftHanded".into(), json!(false));
        stored.insert("naturalScroll".into(), json!(true));
        stored.insert("tapToClick".into(), json!(true));
        stored.insert("disableWhileTyping".into(), json!(true));
        stored.insert("scrollFactor".into(), json!(1.5));
        assert_eq!(
            set_input_action_from_overrides(&stored),
            Some(lume_wm::WmAction::SetInput {
                kb_layout: Some("custom".into()),
                kb_variant: Some("backslash_p".into()),
                kb_model: Some("pc105".into()),
                kb_options: Some("compose:ralt".into()),
                repeat_rate: Some(35),
                repeat_delay: Some(400),
                accel_profile: Some("flat".into()),
                accel_speed: Some(0.4),
                left_handed: Some(false),
                natural_scroll: Some(true),
                tap_to_click: Some(true),
                disable_while_typing: Some(true),
                scroll_factor: Some(1.5),
            })
        );
        assert_eq!(set_input_action_from_overrides(&Map::new()), None);
    }
}
