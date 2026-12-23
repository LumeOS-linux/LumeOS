// SPDX-License-Identifier: GPL-3.0-or-later
//! Window decorations (services/HyprDecorations.qml), the shell's half:
//! settings.json `hypr_decorations` (sparse overrides of decorations.lua:
//! gaps, border, rounding, opacity, shadow) applied to Hyprland at start
//! and again after every `configreloaded`, every settings.json change and
//! every light/dark flip (the shadow is black and stronger in dark). A
//! Hyprland reload goes back to decorations.lua; this is what makes the
//! user's values survive it. The Settings app applies what its page moves;
//! the builder is shared (lume_settings_core::decorations::eval_request).
//!
//! And the lume:decorations-opaque mode (Super+W): the focused window at
//! `active_opacity` 1.0 over the stored value, never written to
//! settings.json, so a second press gives back exactly what the user had.
//! The mode is compositor state: it is mirrored in
//! `$XDG_RUNTIME_DIR/lumeos-opaque-<signature>.json` (the QML's file,
//! which the Settings app reads), so a restart of the bar inside the same
//! Hyprland resumes it and a new Hyprland starts without it. Leaving the
//! mode re-emits the value that was in effect when it was entered (read
//! from the compositor then); the QML fell back to `hyprctl reload` when it
//! had none, and a reload is what took the session down once (hyprbars).
//!
//! Everything goes over Hyprland's request socket: no process. Asleep at rest.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use lume_settings_core::decorations as deco;
use lume_settings_core::hypr_input;
use lume_settings_core::multitasking;
use lume_settings_core::store::{self, Store};
use crate::file_watch;
use serde_json::{Map, Value, json};
use tokio::io::AsyncBufReadExt;
use tokio::sync::{mpsc, watch};

use crate::hypr::{self, publish};

/// What the bar may show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The focused window is forced opaque (Super+W).
    pub opaque: bool,
}

#[derive(Debug)]
enum Input {
    Settings,
    Reloaded,
    Theme,
    ToggleOpaque,
}

/// The running service's door, for [`toggle_opaque`].
static INPUT: Mutex<Option<mpsc::UnboundedSender<Input>>> = Mutex::new(None);

/// lume:decorations-opaque: the focused window fully opaque, or back.
/// Nothing when the service is not running.
pub fn toggle_opaque() {
    if let Some(tx) = INPUT.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(Input::ToggleOpaque);
    }
}

/// The Super+W mode as mirrored for the running compositor.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mode {
    pub active: bool,
    /// The active_opacity to give back on leaving (None: nothing known).
    pub restore: Option<f64>,
}

fn mode_path() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_else(|_| "unknown".into());
    PathBuf::from(format!("{dir}/lumeos-opaque-{sig}.json"))
}

impl Mode {
    fn load() -> Mode {
        let Some(v) = std::fs::read_to_string(mode_path()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            return Mode::default();
        };
        let active = v.get("active") == Some(&Value::Bool(true));
        Mode { active, restore: if active { v.get("restore").and_then(Value::as_f64) } else { None } }
    }

    fn save(&self) {
        let path = mode_path();
        let body = json!({ "active": self.active, "restore": if self.active { json!(self.restore) } else { Value::Null } });
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, format!("{body}\n")).is_err() || std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            log::warn!("decorations: could not save {}", path.display());
        }
    }
}

/// The overrides stored in settings.json.
fn overrides(settings: &Store) -> Map<String, Value> {
    settings.object("hypr_decorations").cloned().unwrap_or_default()
}

/// Snapshot of every `settings.json` key that affects `apply`, `apply_blur`, or
/// `apply_animations`, so post-arm notifications and unrelated settings writes
/// do not send duplicate compositor commands.
fn deco_snapshot(settings: &Store) -> [Option<Value>; 7] {
    [
        settings.get("hypr_decorations").cloned(),
        settings.get("accent").cloned(),
        settings.get("blur_enabled").cloned(),
        settings.get("blur_intensity").cloned(),
        settings.get("blur_windows").cloned(),
        settings.get("hypr_motion").cloned(),
        settings.get("hypr_animations").cloned(),
    ]
}

fn input_overrides(settings: &Store) -> Map<String, Value> {
    settings.object(hypr_input::SETTINGS_KEY).cloned().unwrap_or_default()
}

fn layout_overrides(settings: &Store) -> Map<String, Value> {
    settings.object(multitasking::SETTINGS_KEY).cloned().unwrap_or_default()
}

/// What `active_opacity` becomes in the next apply: 1.0 in the mode, the
/// value to give back right after leaving it, else the stored one (None).
fn active_override(mode: &Mode, leaving: Option<f64>) -> Option<f64> {
    if mode.active { Some(1.0) } else { leaving }
}

/// COSMIC's light/dark switch (toggle-theme writes it on every flip).
fn mode_file() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("cosmic/com.system76.CosmicTheme.Mode/v1/is_dark")
}

fn is_dark() -> bool {
    std::fs::read_to_string(mode_file()).map(|s| s.trim() == "true").unwrap_or(true)
}

/// Starts the service. On the caller's tokio runtime.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    if crate::observer::on() {
        return rx;
    }
    let (in_tx, in_rx) = mpsc::unbounded_channel();
    *INPUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(in_tx.clone());
    tokio::spawn(file_watch::watch_to_channel("decorations", store::default_path(), in_tx.clone(), || Input::Settings));
    tokio::spawn(file_watch::watch_to_channel("decorations", mode_file(), in_tx.clone(), || Input::Theme));
    if !hypr::is_lume_comp() {
        tokio::spawn(watch_reloads(in_tx));
    }
    tokio::spawn(run(tx, in_rx));
    rx
}

async fn run(tx: watch::Sender<State>, mut inputs: mpsc::UnboundedReceiver<Input>) {
    let mut settings = Store::open(store::default_path());
    let mut mode = Mode::load();
    let mut dark = is_dark();
    // The stored activeOpacity last seen: a new number while the mode is on
    // is the user moving the slider (here or in Settings), which wins.
    let mut seen_active = overrides(&settings).get("activeOpacity").cloned();
    let mut seen_deco = deco_snapshot(&settings);
    let mut seen_input = settings.get(hypr_input::SETTINGS_KEY).cloned();
    let mut seen_layout = settings.get(multitasking::SETTINGS_KEY).cloned();
    let mut leaving: Option<f64> = None;
    publish(&tx, State { opaque: mode.active });
    apply(&settings, &mode, dark, leaving.take()).await;
    apply_blur(&settings).await;
    apply_animations(&settings).await;
    apply_input(&settings).await;
    apply_layout(&settings).await;
    loop {
        let input = tokio::select! {
            _ = tx.closed() => break,
            i = inputs.recv() => match i { Some(i) => i, None => break },
        };
        // A burst (a settings write, a reload's events) is one apply.
        let mut batch = vec![input];
        tokio::time::sleep(Duration::from_millis(30)).await;
        while let Ok(more) = inputs.try_recv() {
            batch.push(more);
        }
        let mut reapply_deco = false;
        let mut reapply_input = false;
        let mut reapply_layout = false;
        for input in batch {
            match input {
                Input::Settings => {
                    if let Err(e) = settings.reload() {
                        if e.is_not_found() {
                            log::debug!("decorations: settings.json: {e}");
                        } else {
                            log::warn!("decorations: settings.json: {e}");
                        }
                        continue;
                    }
                    let now = overrides(&settings).get("activeOpacity").cloned();
                    if mode.active && now.as_ref().is_some_and(Value::is_number) && now != seen_active {
                        mode = Mode::default();
                        mode.save();
                    }
                    seen_active = now;
                    let now_deco = deco_snapshot(&settings);
                    if now_deco != seen_deco {
                        seen_deco = now_deco;
                        reapply_deco = true;
                    }

                    let now_input = settings.get(hypr_input::SETTINGS_KEY).cloned();
                    if now_input != seen_input {
                        seen_input = now_input;
                        reapply_input = true;
                    }
                    let now_layout = settings.get(multitasking::SETTINGS_KEY).cloned();
                    if now_layout != seen_layout {
                        seen_layout = now_layout;
                        reapply_layout = true;
                    }
                }
                Input::Theme => {
                    let next_dark = is_dark();
                    if next_dark != dark {
                        dark = next_dark;
                        reapply_deco = true;
                    }
                }
                Input::Reloaded => {
                    reapply_deco = true;
                    reapply_input = true;
                    reapply_layout = true;
                }
                Input::ToggleOpaque => {
                    if mode.active {
                        leaving = mode.restore;
                        if leaving.is_none() && !overrides(&settings).contains_key("activeOpacity") {
                            // No "unset" in hl.config: 1.0 stays until the next reload.
                            log::warn!("decorations: nothing known to give back; opaque until Hyprland reloads");
                        }
                        mode = Mode::default();
                    } else {
                        // What is in effect now, the slider's value or decorations.lua's.
                        let effective = effective_active_opacity().await;
                        let stored = overrides(&settings).get("activeOpacity").and_then(Value::as_f64);
                        mode = Mode { active: true, restore: effective.or(stored) };
                    }
                    mode.save();
                    reapply_deco = true;
                }
            }
        }
        publish(&tx, State { opaque: mode.active });
        if reapply_deco {
            apply(&settings, &mode, dark, leaving.take()).await;
            apply_blur(&settings).await;
            apply_animations(&settings).await;
        }
        if reapply_input {
            apply_input(&settings).await;
        }
        if reapply_layout {
            apply_layout(&settings).await;
        }
    }
    *INPUT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Sends one `eval hl.config(...)` over Hyprland's request socket.
async fn send_eval(tag: &str, req: &str) {
    if hypr::is_lume_comp() {
        return;
    }
    match hypr::request(req).await {
        Ok(answer) if answer.trim().is_empty() || answer.trim() == "ok" => {}
        Ok(answer) => log::warn!("{tag}: {}", answer.trim()),
        Err(e) => log::warn!("{tag}: {e}"),
    }
}

/// The accent told to lume-comp: the user's, or the token's.
fn accent(settings: &Store, dark: bool) -> String {
    lume_tokens::accent(settings.get("accent").and_then(Value::as_str), dark).hex()
}

/// Applies window decorations and theme overrides to the active compositor.
async fn apply(settings: &Store, mode: &Mode, dark: bool, leaving: Option<f64>) {
    // Not read yet = nothing known to apply.
    if !settings.is_read() {
        return;
    }
    if hypr::is_lume_comp() {
        let accent = accent(settings, dark);
        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::SetTheme { dark, accent }).await {
            log::debug!("lume-comp set_theme: {err}");
        }
        if let Some(action) = deco::set_decorations_action(&overrides(settings))
            && let Err(err) = lume_wm::lume_comp::send_action(action).await
        {
            log::debug!("lume-comp set_decorations: {err}");
        }
        return;
    }
    let Some(req) = deco::eval_request(&overrides(settings), dark, active_override(mode, leaving)) else { return };
    send_eval("decorations", &req).await;
}

/// Temporarily locks Hyprland blur completely OFF while blur & transparency
/// are being reworked (matches the locked toggles in `lume-settings`).
const BLUR_LOCKED_OFF: bool = true;

/// Applies master blur (`blur_enabled`, `blur_intensity`, `blur_windows`) from
/// `settings.json`: natively via `WmAction::SetBlur` on `lume-comp`, or
/// Hyprland `eval` on Hyprland.
async fn apply_blur(settings: &Store) {
    if !settings.is_read() {
        return;
    }
    if hypr::is_lume_comp() {
        if let Some(enabled) = settings.get("blur_enabled").and_then(Value::as_bool)
            && let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::SetBlur { enabled }).await
        {
            log::debug!("lume-comp set_blur: {err}");
        }
        return;
    }
    if BLUR_LOCKED_OFF {
        let req = "eval hl.config({decoration={blur={enabled=false}}}) hl.window_rule({name=\"shell-only-blur\",match={class=\".*\"},no_blur=true}) hl.window_rule({name=\"lumeos-popup-blur\",match={class=\"^(org\\\\.lumeos\\\\.Settings|org\\\\.lumeos\\\\.Term)$\"},no_blur=true})";
        send_eval("blur", req).await;
        return;
    }
    if settings.get("blur_enabled").is_none()
        && settings.get("blur_intensity").is_none()
        && settings.get("blur_windows").is_none()
    {
        return;
    }
    const LEVELS: [(i64, i64); 10] = [
        (1, 2), (2, 2), (3, 2), (4, 2), (5, 2),
        (4, 3), (5, 3), (6, 3), (7, 3), (8, 3),
    ];
    let enabled = settings.bool("blur_enabled", false);
    let level = settings.i64("blur_intensity", 5).clamp(1, 10) as usize;
    let (size, passes) = LEVELS[level - 1];
    let win = enabled && settings.bool("blur_windows", false);
    // Keep `popups=true` whenever shell blur is enabled (independent of
    // `blur_windows`) so translucent Wayland `xdg_popup` menus across our apps
    // always receive Kawase GPU blur (CPopup::shouldBlur ignores parent
    // `no_blur`). Exempt `org.lumeos.Settings` (frosted sidebar) and
    // `org.lumeos.Term` (frosted topbar replacing `hyprbars:no_bar=1`) from
    // `no_blur`; both clip their blur region strictly via
    // `ext-background-effect` so the content body never incurs live blur when
    // `blur_windows` is off.
    let blur = if enabled {
        format!("{{enabled=true,size={size},passes={passes},popups=true}}")
    } else {
        "{enabled=false}".to_string()
    };
    let win_rule = if win { "no_blur=false" } else { "no_blur=true" };
    let settings_sidebar_rule = if enabled { "no_blur=false" } else { "no_blur=true" };
    let req = format!(
        "eval hl.config({{decoration={{blur={blur}}}}}) hl.window_rule({{name=\"shell-only-blur\",match={{class=\".*\"}},{win_rule}}}) hl.window_rule({{name=\"lumeos-popup-blur\",match={{class=\"^(org\\\\.lumeos\\\\.Settings|org\\\\.lumeos\\\\.Term)$\"}},{settings_sidebar_rule}}})"
    );
    send_eval("blur", &req).await;
}

/// Applies compositor animation enablement natively on `lume-comp`.
async fn apply_animations(settings: &Store) {
    if !settings.is_read() || !hypr::is_lume_comp() {
        return;
    }
    let enabled = settings
        .object("hypr_motion")
        .and_then(|m| m.get("enabled"))
        .and_then(Value::as_bool)
        .or_else(|| settings.get("hypr_animations").and_then(Value::as_bool));
    if let Some(enabled) = enabled
        && let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::SetAnimations { enabled }).await
    {
        log::debug!("lume-comp set_animations: {err}");
    }
}

/// Re-applies Keyboard and Mouse/Touchpad overrides (`hypr_input`).
async fn apply_input(settings: &Store) {
    if !settings.is_read() {
        return;
    }
    if hypr::is_lume_comp() {
        if let Some(action) = hypr_input::set_input_action_from_overrides(&input_overrides(settings))
            && let Err(err) = lume_wm::lume_comp::send_action(action).await
        {
            log::debug!("lume-comp set_input: {err}");
        }
        return;
    }
    let Some(req) = hypr_input::eval_overrides(&input_overrides(settings)) else { return };
    send_eval("hypr_input", &req).await;
}

/// Re-applies Multitasking overrides (`hypr_layout`) on Hyprland.
async fn apply_layout(settings: &Store) {
    if !settings.is_read() || hypr::is_lume_comp() {
        return;
    }
    let Some(req) = multitasking::eval_overrides(&layout_overrides(settings)) else { return };
    send_eval("hypr_layout", &req).await;
}

/// `decoration:active_opacity` as Hyprland has it now.
async fn effective_active_opacity() -> Option<f64> {
    if hypr::is_lume_comp() {
        return None;
    }
    let answer = hypr::request("j/getoption decoration:active_opacity").await.ok()?;
    serde_json::from_str::<Value>(&answer).ok()?.get("float").and_then(Value::as_f64)
}

/// `configreloaded` on socket2: decorations.lua is back, re-apply. Reconnects.
/// No loop: our `hl.config` only schedules a refresh of the values it set;
/// Hyprland posts this event from a whole reload alone (0.57.2's
/// CConfigManager::postConfigReload).
async fn watch_reloads(tx: mpsc::UnboundedSender<Input>) {
    // Outside Hyprland there is no socket: retried ever more rarely.
    let mut wait = 2;
    loop {
        let path = format!("{}/.socket2.sock", hypr::socket_dir());
        let Ok(stream) = tokio::net::UnixStream::connect(&path).await else {
            if tx.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
            wait = (wait * 2).min(30);
            continue;
        };
        wait = 2;
        let mut lines = tokio::io::BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.starts_with("configreloaded>>") && tx.send(Input::Reloaded).is_err() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lume_comp_is_told_the_token_s_accent_without_a_choice() {
        let of = |json: &str| {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("lume-deco-accent-{nanos}"));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("settings.json");
            std::fs::write(&path, json).unwrap();
            let told = [true, false].map(|dark| accent(&Store::open(&path), dark));
            std::fs::remove_dir_all(dir).unwrap();
            told
        };
        let token = [true, false].map(|dark| lume_tokens::accent(None, dark).hex());
        assert_eq!(of("{}"), token);
        assert_eq!(of(r#"{"accent":""}"#), token);
        assert_eq!(of(r##"{"accent":"#006ECE"}"##), ["#006ECE", "#006ECE"]);
    }

    #[test]
    fn the_mode_forces_one_and_leaving_gives_back() {
        let on = Mode { active: true, restore: Some(0.9) };
        assert_eq!(active_override(&on, None), Some(1.0));
        assert_eq!(active_override(&Mode::default(), Some(0.9)), Some(0.9));
        assert_eq!(active_override(&Mode::default(), None), None);
    }

    #[test]
    fn eval_carries_the_overrides_and_the_mode() {
        let mut stored = Map::new();
        stored.insert("rounding".into(), json!(15));
        stored.insert("activeOpacity".into(), json!(0.9));
        let normal = deco::eval_request(&stored, false, None).unwrap();
        assert!(normal.starts_with("eval hl.config(") && normal.contains("rounding=15") && normal.contains("0.900"), "{normal}");
        let opaque = deco::eval_request(&stored, false, active_override(&Mode { active: true, restore: None }, None)).unwrap();
        assert!(opaque.contains("1.000") && !opaque.contains("0.900"), "{opaque}");
        // Nothing stored and no mode: nothing to send.
        assert_eq!(deco::eval_request(&Map::new(), false, None), None);
    }
}
