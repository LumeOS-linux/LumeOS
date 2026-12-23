//! The window menu's data and actions (WindowMenu.qml): what macOS hangs off
//! the green button, opened from the button on hyprbars' title bar
//! (`lume:window-menu`). It acts on the focused window: hyprbars focuses the
//! window whose bar was clicked before it runs the button's command.
//!
//! The target is read over Hyprland's socket (no hyprctl process); each
//! action is one Lua dispatch, the QML's own.

use serde::Deserialize;

use crate::hypr;

/// Another monitor the window can move to, onto its shown workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct Other {
    pub name: String,
    /// "Built-in Display", else the connector ("HDMI-A-1").
    pub label: String,
    pub built_in: bool,
    pub workspace: i32,
}

/// The window the menu acts on, as it opened.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Target {
    pub address: String,
    pub floating: bool,
    pub pinned: bool,
    pub fullscreen: bool,
    pub grouped: bool,
    /// Its workspace (minimize needs a normal one, >= 1).
    pub workspace: i32,
    /// Its monitor's connector.
    pub monitor: String,
    /// The pointer on that monitor, in logical px from its top-left corner.
    pub pointer: (f32, f32),
    pub others: Vec<Other>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Fill,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Tile(Side),
    Center,
    Fullscreen,
    Float,
    Pin,
    Group,
    /// Move to that monitor's shown workspace, following it.
    MoveTo(i32),
    Minimize,
    Close,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawWorkspace {
    id: i32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawWindow {
    address: String,
    floating: bool,
    pinned: bool,
    fullscreen: serde_json::Value,
    grouped: Vec<serde_json::Value>,
    workspace: RawWorkspace,
    monitor: i64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawMonitor {
    id: i64,
    name: String,
    x: f64,
    y: f64,
    #[serde(rename = "activeWorkspace")]
    active_workspace: RawWorkspace,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawCursor {
    x: f64,
    y: f64,
}

/// A laptop panel (Hypr.qml `isBuiltIn`).
pub fn built_in(connector: &str) -> bool {
    connector
        .to_ascii_lowercase()
        .split('-')
        .any(|p| p == "edp" || p == "lvds" || p == "dsi")
}

/// The focused window, its monitor and the pointer; None with no window.
pub async fn probe() -> Option<Target> {
    let (window, cursor, monitors) = tokio::join!(
        hypr::request("j/activewindow"),
        hypr::request("j/cursorpos"),
        hypr::request("j/monitors"),
    );
    target(serde_json::from_str(&window.ok()?).ok()?, cursor.ok(), monitors.ok())
}

/// The window at `address`, as [`probe`] gives the focused one: for a menu
/// that has taken the keyboard, when lume-comp has no focused window to tell.
pub async fn probe_window(address: &str) -> Option<Target> {
    let (windows, cursor, monitors) = tokio::join!(
        hypr::request("j/clients"),
        hypr::request("j/cursorpos"),
        hypr::request("j/monitors"),
    );
    target(find(&windows.ok()?, address)?, cursor.ok(), monitors.ok())
}

fn find(windows: &str, address: &str) -> Option<RawWindow> {
    let all: Vec<serde_json::Value> = serde_json::from_str(windows).ok()?;
    all.into_iter().filter_map(|v| serde_json::from_value::<RawWindow>(v).ok()).find(|w| w.address == address)
}

fn target(w: RawWindow, cursor: Option<String>, monitors: Option<String>) -> Option<Target> {
    if w.address.is_empty() {
        return None;
    }
    let c: RawCursor = cursor.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let all: Vec<serde_json::Value> = monitors.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let monitors: Vec<RawMonitor> = all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
    let m = monitors.iter().find(|m| m.id == w.monitor)?;
    let fullscreen = match &w.fullscreen {
        serde_json::Value::Bool(b) => *b,
        v => v.as_i64().unwrap_or(0) > 0,
    };
    let others = monitors
        .iter()
        .filter(|o| o.name != m.name && o.active_workspace.id != 0)
        .map(|o| {
            let builtin = built_in(&o.name);
            let label = if builtin {
                "Built-in Display".to_string()
            } else {
                o.name.clone()
            };
            Other { name: o.name.clone(), label, built_in: builtin, workspace: o.active_workspace.id }
        })
        .collect();
    Some(Target {
        address: w.address,
        floating: w.floating,
        pinned: w.pinned,
        fullscreen,
        grouped: !w.grouped.is_empty(),
        workspace: w.workspace.id,
        monitor: m.name.clone(),
        pointer: ((c.x - m.x) as f32, (c.y - m.y) as f32),
        others,
    })
}

/// The config's helper when it has one, else the plain dispatcher.
const FLOAT_TOGGLE: &str =
    r#"if FloatToggle then FloatToggle() else hl.dispatch(hl.dsp.window.float({ action = "toggle" })) end"#;
const PIN_TOGGLE: &str = r#"if Pinned and Pinned.toggle then Pinned.toggle() else local w = hl.get_active_window() if w and not w.floating then hl.dispatch(hl.dsp.window.float({ action = "enable" })) end hl.dispatch(hl.dsp.window.pin()) end"#;

/// The slot the tiler would give: the monitor less its reserved strips and
/// gaps_out, halves split by 2 x gaps_in; the window's border and the
/// hyprbars bar (drawn above the client) go inside it.
fn tile_lua(sel: &str, side: Side) -> String {
    let side = match side {
        Side::Left => "left",
        Side::Right => "right",
        Side::Top => "top",
        Side::Bottom => "bottom",
        Side::Fill => "fill",
    };
    format!(
        "local w = hl.get_window({sel}) if not (w and w.monitor) then return end \
local m = w.monitor local s = (m.scale and m.scale > 0) and m.scale or 1 local r = m.reserved or {{}} \
local rot = ((m.transform or 0) % 2) == 1 \
local mw, mh = rot and m.height or m.width, rot and m.width or m.height \
local function g(k) local v = hl.get_config(k) if type(v) == \"table\" then return v.left or 0 end return tonumber(v) or 0 end \
local go, gi, b = g(\"general.gaps_out\"), g(\"general.gaps_in\"), g(\"general.border_size\") \
local bar = tonumber(hl.get_config(\"plugin.hyprbars.bar_height\")) or 0 \
local X, Y = m.x + (r.left or 0) + go, m.y + (r.top or 0) + go \
local W, H = mw / s - (r.left or 0) - (r.right or 0) - 2 * go, mh / s - (r.top or 0) - (r.bottom or 0) - 2 * go \
local side = \"{side}\" local x, y, ww, hh = X, Y, W, H \
if side == \"left\" then ww = (W - 2 * gi) / 2 elseif side == \"right\" then ww = (W - 2 * gi) / 2 x = X + ww + 2 * gi \
elseif side == \"top\" then hh = (H - 2 * gi) / 2 elseif side == \"bottom\" then hh = (H - 2 * gi) / 2 y = Y + hh + 2 * gi end \
local function n(v) return math.floor(v + 0.5) end \
if (w.fullscreen or 0) > 0 then hl.dispatch(hl.dsp.focus({{ window = {sel} }})) hl.dispatch(hl.dsp.window.fullscreen()) end \
if not w.floating then hl.dispatch(hl.dsp.window.float({{ action = \"enable\", window = {sel} }})) end \
hl.dispatch(hl.dsp.window.resize({{ x = n(ww - 2 * b), y = n(hh - 2 * b - bar), window = {sel} }})) \
hl.dispatch(hl.dsp.window.move({{ x = n(x + b), y = n(y + b + bar), window = {sel} }}))"
    )
}

/// The dispatch for `action` on `target`: one Lua function. Each one focuses
/// the target first where a helper acts on "the active window".
pub fn lua(action: &Action, target: &Target) -> String {
    let sel = format!("\"address:{}\"", target.address);
    let focus = format!("hl.dispatch(hl.dsp.focus({{ window = {sel} }}))");
    let body = match action {
        Action::Tile(side) => tile_lua(&sel, *side),
        Action::Center => format!(
            "{focus} if not hl.get_window({sel}).floating then hl.dispatch(hl.dsp.window.float({{ action = \"enable\", window = {sel} }})) end hl.dispatch(hl.dsp.window.center())"
        ),
        Action::Fullscreen => format!("{focus} hl.dispatch(hl.dsp.window.fullscreen())"),
        Action::Float => format!("{focus} {FLOAT_TOGGLE}"),
        Action::Pin => format!("{focus} {PIN_TOGGLE}"),
        Action::Group => format!("{focus} hl.dispatch(hl.dsp.group.toggle())"),
        Action::MoveTo(ws) => format!("hl.dispatch(hl.dsp.window.move({{ workspace = {ws}, follow = true, window = {sel} }}))"),
        Action::Minimize => format!(
            "if MinimizeWindow then MinimizeWindow({sel}) else hl.dispatch(hl.dsp.window.move({{ workspace = \"special:min{}\", follow = false, window = {sel} }})) end",
            target.workspace
        ),
        Action::Close => format!("hl.dispatch(hl.dsp.window.close({{ window = {sel} }}))"),
    };
    format!("function() {body} end")
}

/// Runs `action` on `target`.
pub async fn run(action: Action, target: Target) {
    if hypr::is_lume_comp() {
        let id = target.address;
        let wm_action = match action {
            Action::Close => Some(lume_wm::WmAction::CloseWindow { id }),
            Action::Minimize => Some(lume_wm::WmAction::MinimizeWindow { id }),
            Action::Fullscreen => Some(lume_wm::WmAction::ToggleFullscreen { id }),
            Action::Float => Some(lume_wm::WmAction::ToggleFloat { id }),
            Action::MoveTo(ws) => {
                let _ = lume_wm::lume_comp::send_action(lume_wm::WmAction::MoveWindowToWorkspace {
                    id,
                    workspace: ws,
                })
                .await;
                Some(lume_wm::WmAction::FocusWorkspace { id: ws })
            }
            _ => None,
        };
        if let Some(act) = wm_action
            && let Err(err) = lume_wm::lume_comp::send_action(act).await
        {
            log::warn!("lume-comp winmenu action failed: {err}");
        }
        return;
    }
    hypr::dispatch(&lua(&action, &target)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target { address: "0xabc".into(), workspace: 3, ..Default::default() }
    }

    /// As lume-comp tells it with a menu open: no window has the focus.
    #[test]
    fn a_window_is_found_by_its_address_with_no_focus_anywhere() {
        let windows = r#"[
            {"address":"win-1","floating":true,"workspace":{"id":1,"name":"1"},"monitor":0,"focusHistoryID":1},
            {"address":"win-2","floating":false,"workspace":{"id":2,"name":"2"},"monitor":0,"focusHistoryID":2}
        ]"#;
        let monitors = r#"[{"id":0,"name":"DP-1","x":0,"y":0,"activeWorkspace":{"id":2,"name":"2"}}]"#;
        let t = super::target(find(windows, "win-2").unwrap(), None, Some(monitors.into())).unwrap();
        assert_eq!((t.address.as_str(), t.workspace, t.floating, t.monitor.as_str()), ("win-2", 2, false, "DP-1"));
        // Gone meanwhile, or none was asked for.
        assert!(find(windows, "win-3").is_none() && find(windows, "").is_none());
        assert!(super::target(RawWindow::default(), None, Some(monitors.into())).is_none());
    }

    #[test]
    fn actions_match_the_qml() {
        let t = target();
        assert_eq!(
            lua(&Action::Close, &t),
            r#"function() hl.dispatch(hl.dsp.window.close({ window = "address:0xabc" })) end"#
        );
        assert_eq!(
            lua(&Action::Minimize, &t),
            r#"function() if MinimizeWindow then MinimizeWindow("address:0xabc") else hl.dispatch(hl.dsp.window.move({ workspace = "special:min3", follow = false, window = "address:0xabc" })) end end"#
        );
        assert_eq!(
            lua(&Action::MoveTo(8), &t),
            r#"function() hl.dispatch(hl.dsp.window.move({ workspace = 8, follow = true, window = "address:0xabc" })) end"#
        );
        let tile = lua(&Action::Tile(Side::Right), &t);
        assert!(tile.contains(r#"local side = "right""#));
        assert!(tile.contains("local r = m.reserved or {}"));
        assert!(tile.contains("local rot = ((m.transform or 0) % 2) == 1"));
        assert!(tile.contains("local mw, mh = rot and m.height or m.width, rot and m.width or m.height"));
        assert!(tile.starts_with("function() local w = hl.get_window(\"address:0xabc\")"));
    }

    #[test]
    fn built_in_panels() {
        assert!(built_in("eDP-1"));
        assert!(!built_in("HDMI-A-1"));
        assert!(!built_in("DP-2"));
    }
}
