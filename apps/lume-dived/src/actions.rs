// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns "click the search box and type X" into verified input.
//!
//! Every pointer step goes through the same pipeline, and every stage is traced:
//! 1. **resolve** the target: scene element id → exact name → visual specialist → raw point
//! 2. **re-check** it live: moved? scrolled away? covered by something?
//! 3. **act** through `lume-comp` (or uinput on older sessions)
//! 4. **confirm**: text is only typed after the intended field owns keyboard focus, and Enter
//!    is only pressed after the field was read back and holds that text

use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::{DaemonEvent, DivePhase, StepEntry};
use lume_dive_core::safety::is_window_blocked;
use lume_wm::{DiveInputOp, DiveMode, DiveMouseButton, WmState, WmWindow};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::capture::capture_screen;
use crate::daemon::{SharedState, dispatch_ops, native_input, remap_point, update_wm_state};
use crate::scene::{Element, Scene, scene_event};
use crate::trace;

/// Resolution sent to the visual specialist. Windows up to this size are sent 1:1.
pub const AIM_CAPTURE_DIM: u32 = 1536;
/// A scene younger than this can be reused to look up a name.
const SCENE_FRESH: Duration = Duration::from_millis(1500);
const FOCUS_TIMEOUT: Duration = Duration::from_millis(350);
/// How long a field may take to show what was typed before it counts as wrong.
const TEXT_TIMEOUT: Duration = Duration::from_millis(400);
const MAX_STEPS: usize = 32;
/// Tool calls that act on the screen allowed for one request of the user.
const MAX_BATCHES_PER_TURN: usize = 12;

/// What was already done for the current request. A model that sees no visible change tends to
/// repeat the same click forever (traced live: 8 identical clicks), which could submit a form
/// eight times, so repetition is stopped here and not only asked for in the prompt.
#[derive(Debug, Default)]
pub struct TurnGuard {
    batches: usize,
    last: Option<LastBatch>,
}

#[derive(Debug)]
struct LastBatch {
    /// The steps by what they mean: element ids change with every scene.
    intent: Vec<String>,
    /// Signature of the screen it left behind.
    screen: u64,
    error: Option<String>,
}

impl TurnGuard {
    /// Refuses the batch when it would repeat the previous one on an unchanged screen.
    fn admit(&mut self, intent: &[String], screen: u64) -> Result<(), String> {
        if self.batches >= MAX_BATCHES_PER_TURN {
            return Err(format!(
                "stopped: {MAX_BATCHES_PER_TURN} action batches for one request. Tell the user where it got stuck"
            ));
        }
        if let Some(last) = &self.last
            && last.intent == intent
            && last.screen == screen
        {
            // Telling a failure apart matters: "already done" made the assistant announce a
            // search that never happened.
            return Err(match &last.error {
                None => "already done: this exact action ran a moment ago and the screen is the same. \
                         Do not repeat it; tell the user what was done"
                    .into(),
                Some(error) => format!(
                    "NOT done: this exact action failed a moment ago ({error}) and the screen is the same. \
                     Try a different way, or tell the user it did not work and why"
                ),
            });
        }
        self.batches += 1;
        Ok(())
    }
}

const STATE_MULTI_LINE: u32 = 17;
const STATE_SINGLE_LINE: u32 = 26;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub element: Option<u32>,
    pub text: Option<String>,
    pub point: Option<(f64, f64)>,
}

impl Target {
    fn is_empty(&self) -> bool {
        self.element.is_none() && self.text.is_none() && self.point.is_none()
    }

    fn label(&self) -> String {
        match (&self.text, self.element, self.point) {
            (Some(t), _, _) => t.clone(),
            (_, Some(id), _) => format!("#{id}"),
            (_, _, Some((x, y))) => format!("({x:.0},{y:.0})"),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Click { at: Target, button: DiveMouseButton, count: u8 },
    Hover { at: Target },
    Scroll { at: Target, dx: f64, dy: f64 },
    Type { at: Target, text: String, submit: bool },
    Keys { keys: Vec<String> },
}

/// Parses one step leniently (models send ids as strings) but explains every rejection,
/// because the message goes back to the model so it can correct itself.
pub fn parse_step(raw: &Value) -> Result<Step, String> {
    let number = |key: &str| {
        raw[key].as_f64().or_else(|| raw[key].as_str().and_then(|s| s.trim().parse().ok()))
    };
    let at = Target {
        element: number("element").filter(|n| *n >= 0.0).map(|n| n as u32),
        text: raw["target"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        point: number("x").zip(number("y")),
    };
    let kind = raw["type"].as_str().unwrap_or_default();
    match kind {
        "click" | "pointer_click" => {
            let button = match raw["button"].as_str().unwrap_or("left") {
                "right" => DiveMouseButton::Right,
                "middle" => DiveMouseButton::Middle,
                _ => DiveMouseButton::Left,
            };
            if at.is_empty() {
                return Err("click needs `element` (id from the list) or `target` (description)".into());
            }
            let count = raw["count"].as_u64().unwrap_or(1).clamp(1, 3) as u8;
            Ok(Step::Click { at, button, count })
        }
        "hover" | "pointer_move_abs" => {
            if at.is_empty() {
                return Err("hover needs `element` or `target`".into());
            }
            Ok(Step::Hover { at })
        }
        "scroll" | "pointer_scroll" => {
            let (dx, dy) = (number("dx").unwrap_or(0.0), number("dy").unwrap_or(0.0));
            if dx == 0.0 && dy == 0.0 {
                return Err("scroll needs `dy` (positive = down) or `dx`".into());
            }
            Ok(Step::Scroll { at, dx, dy })
        }
        "type_text" | "type" => {
            let text = raw["text"].as_str().unwrap_or_default().to_string();
            if text.is_empty() {
                return Err("type_text needs a non-empty `text`".into());
            }
            Ok(Step::Type { at, text, submit: raw["submit"].as_bool().unwrap_or(false) })
        }
        "key_combo" | "keys" => {
            let keys: Vec<String> = raw["keys"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|k| k.as_str().map(String::from))
                .collect();
            if keys.is_empty() {
                return Err("key_combo needs `keys`, for example [\"ctrl\",\"t\"]".into());
            }
            Ok(Step::Keys { keys })
        }
        other => Err(format!("unknown step type '{other}'")),
    }
}

/// A target resolved to one global point, with the evidence for it.
#[derive(Debug, Clone)]
struct Aimed {
    point: (f64, f64),
    element: Option<Element>,
    method: String,
    hit_test: &'static str,
}

#[derive(Debug, Default)]
pub struct Report {
    pub error: Option<String>,
    /// One line per executed step, in the words the model should use to report back.
    pub done: Vec<String>,
    /// What is different on screen after the batch.
    pub changed: Option<String>,
    pub scene: Option<Arc<Scene>>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }

    fn fail(error: impl Into<String>) -> Self {
        Self { error: Some(error.into()), ..Self::default() }
    }
}

fn focused_window(wm: &WmState) -> Option<&WmWindow> {
    wm.focused_window
        .as_deref()
        .and_then(|id| wm.windows.iter().find(|w| w.id == id))
        .or_else(|| wm.windows.iter().find(|w| w.focused))
}

async fn fresh_wm(shared: &Arc<Mutex<SharedState>>) -> WmState {
    let comp = { shared.lock().await.comp.clone() };
    let snap = comp.snapshot().await;
    let mut st = shared.lock().await;
    if let Ok(snap) = snap {
        update_wm_state(&mut st, snap);
    }
    st.wm_state.clone()
}

/// Rebuilds the scene of the focused window and traces it.
pub async fn refresh_scene(shared: &Arc<Mutex<SharedState>>, trigger: &str) -> Arc<Scene> {
    let wm = fresh_wm(shared).await;
    let (client, blocked) = {
        let st = shared.lock().await;
        let blocked = focused_window(&wm)
            .is_some_and(|w| is_window_blocked(&w.app_id, &w.title, &st.config));
        (st.scene_client.clone(), blocked)
    };
    // Sensitive windows are never read, not even their labels.
    let scene = if blocked {
        client.build(&WmState::default()).await
    } else {
        client.build(&wm).await
    };
    shared.lock().await.scene_built_at = Some(Instant::now());
    trace::emit("scene.built", scene_event(&scene, trigger));
    scene
}

async fn scene_for_lookup(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Arc<Scene> {
    let (client, built_at) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), st.scene_built_at)
    };
    if let Some(scene) = client.latest().await
        && built_at.is_some_and(|t| t.elapsed() < SCENE_FRESH)
        && focused_window(wm).is_some_and(|w| w.id == scene.window_id && w.title == scene.title)
    {
        return scene;
    }
    refresh_scene(shared, "lookup").await
}

async fn aim_at_element(
    shared: &Arc<Mutex<SharedState>>,
    scene: &Scene,
    element: &Element,
    wm: &WmState,
    method: &str,
) -> Result<Aimed, String> {
    let client = { shared.lock().await.scene_client.clone() };
    let live = client.resolve_live(scene, element, wm).await?;
    if live.hit_test == "covered" {
        let what = live.covered_by.unwrap_or_default();
        return Err(format!("\"{}\" is covered by \"{what}\"", element.name));
    }
    let method = if live.scrolled { format!("{method}+scroll") } else { method.to_string() };
    Ok(Aimed {
        point: live.point,
        element: Some(Element { rect: live.rect, ..element.clone() }),
        method,
        hit_test: live.hit_test,
    })
}

async fn aim_visually(
    shared: &Arc<Mutex<SharedState>>,
    scene: &Scene,
    description: &str,
    wm: &WmState,
) -> Result<Aimed, String> {
    let (config, aimer) = {
        let st = shared.lock().await;
        (st.config.clone(), st.aimer.clone())
    };
    let started = Instant::now();
    let window_id = focused_window(wm).map(|w| w.id.clone());
    let frame = capture_screen(wm, &config, window_id.as_deref(), Some(AIM_CAPTURE_DIM)).await?;
    let capture_ms = started.elapsed().as_millis() as u64;
    let aim = aimer.locate(&config, &frame, description).await;
    trace::emit(
        "aim.vision",
        json!({
            "target": description,
            "image": [frame.width, frame.height],
            "region": [frame.logical_x, frame.logical_y, frame.logical_width, frame.logical_height],
            "capture_ms": capture_ms,
            "model": aim.as_ref().ok().map(|a| a.model),
            "model_ms": aim.as_ref().ok().map(|a| a.ms),
            "image_point": aim.as_ref().ok().and_then(|a| a.point),
            "error": aim.as_ref().err(),
        }),
    );
    let aim = aim?;
    let (ix, iy) =
        aim.point.ok_or_else(|| format!("\"{description}\" is not visible on this window"))?;
    let x = f64::from(frame.logical_x)
        + ix * f64::from(frame.logical_width) / f64::from(frame.width.max(1));
    let y = f64::from(frame.logical_y)
        + iy * f64::from(frame.logical_height) / f64::from(frame.height.max(1));
    // When the guess lands on a known widget, use the widget's exact geometry instead.
    if let Some(element) = scene.element_at(x, y).cloned()
        && let Ok(aimed) =
            aim_at_element(shared, scene, &element, wm, &format!("vision:{}+snap", aim.model)).await
    {
        return Ok(aimed);
    }
    Ok(Aimed {
        point: (x, y),
        element: None,
        method: format!("vision:{}", aim.model),
        hit_test: "unknown",
    })
}

async fn resolve(
    shared: &Arc<Mutex<SharedState>>,
    target: &Target,
    space: Option<&str>,
) -> Result<Aimed, String> {
    let started = Instant::now();
    let wm = fresh_wm(shared).await;
    let app = focused_window(&wm).map(|w| w.app_id.clone()).unwrap_or_default();
    let outcome = resolve_inner(shared, target, space, &wm).await;
    let ms = started.elapsed().as_millis() as u64;
    match &outcome {
        Ok(a) => trace::emit(
            "aim.resolved",
            json!({
                "target": target.label(),
                "asked": { "element": target.element, "text": target.text, "point": target.point },
                "method": a.method,
                "app": app,
                "element": a.element.as_ref().map(|e| json!({
                    "id": e.id, "role": e.role, "name": e.name, "rect": e.rect
                })),
                "point": a.point,
                "hit_test": a.hit_test,
                "ms": ms,
            }),
        ),
        Err(err) => trace::emit(
            "aim.failed",
            json!({
                "target": target.label(),
                "asked": { "element": target.element, "text": target.text, "point": target.point },
                "app": app,
                "error": err,
                "ms": ms,
            }),
        ),
    }
    outcome
}

async fn resolve_inner(
    shared: &Arc<Mutex<SharedState>>,
    target: &Target,
    space: Option<&str>,
    wm: &WmState,
) -> Result<Aimed, String> {
    let client = { shared.lock().await.scene_client.clone() };
    if let Some(id) = target.element {
        match client.lookup(id).await {
            Some((scene, element)) => {
                match aim_at_element(shared, &scene, &element, wm, "element").await {
                    Ok(aimed) => return Ok(aimed),
                    Err(err) if err.contains("covered") || err.contains("closed") => return Err(err),
                    Err(err) => {
                        // The page re-rendered: the same label usually exists as a new object.
                        let scene = refresh_scene(shared, "relocate").await;
                        let Some(again) = scene.find_by_name(&element.name).cloned() else {
                            return Err(err);
                        };
                        return aim_at_element(shared, &scene, &again, wm, "element+relocated").await;
                    }
                }
            }
            None if target.text.is_none() => {
                return Err(format!("element {id} is not in the current list"));
            }
            None => {}
        }
    }
    if let Some(text) = &target.text {
        let scene = scene_for_lookup(shared, wm).await;
        if let Some(element) = scene.find_by_name(text).cloned() {
            match aim_at_element(shared, &scene, &element, wm, "name").await {
                Err(err) if !err.contains("covered") => {
                    log::debug!("name match for '{text}' failed ({err}); trying vision");
                }
                other => return other,
            }
        }
        return aim_visually(shared, &scene, text, wm).await;
    }
    if let Some((mut x, mut y)) = target.point {
        let capture = { shared.lock().await.last_capture };
        match (space, capture) {
            (Some("global"), _) => {}
            (_, Some(cap)) => remap_point(&cap, space, &mut x, &mut y),
            (_, None) => return Err("coordinates need a dive_see capture first".into()),
        }
        return Ok(Aimed {
            point: (x, y),
            element: None,
            method: format!("coords:{}", space.unwrap_or("auto")),
            hit_test: "unknown",
        });
    }
    Err("step has no target".into())
}

async fn show_cursor(shared: &Arc<Mutex<SharedState>>, (x, y): (f64, f64), label: &str, click: bool) {
    let mut st = shared.lock().await;
    st.agent_cursor_pos = (x as f32, y as f32);
    let mut items = vec![OverlayItem::GhostCursor {
        id: "dive-agent-cursor".into(),
        x: x as f32,
        y: y as f32,
        label: Some(label.chars().take(48).collect()),
        clicking: click,
        color: OverlayColor::Cyan,
        ttl_ms: 5500,
    }];
    if click {
        items.push(OverlayItem::ClickPulse {
            id: "dive-click-pulse".into(),
            x: x as f32,
            y: y as f32,
            color: OverlayColor::Cyan,
            ttl_ms: 1400,
        });
    }
    st.push_overlays(items);
}

/// Sends input and traces it. `secret` hides typed text from the trace.
async fn send(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp], secret: bool) -> Result<(), String> {
    let started = Instant::now();
    let outcome = dispatch_ops(shared, ops).await;
    let shown: Vec<Value> = ops
        .iter()
        .map(|op| match op {
            DiveInputOp::TypeText { text } if secret => {
                json!({ "type": "type_text", "text": format!("[redacted, {} chars]", text.chars().count()) })
            }
            op => serde_json::to_value(op).unwrap_or_default(),
        })
        .collect();
    trace::emit(
        "input.sent",
        json!({
            "backend": outcome.as_ref().ok(),
            "ops": shown,
            "ms": started.elapsed().as_millis() as u64,
            "error": outcome.as_ref().err(),
        }),
    );
    outcome.map(|_| ())
}

/// Clicks an aimed target, preferring the app's own action when there is no native input.
async fn press(
    shared: &Arc<Mutex<SharedState>>,
    aimed: &Aimed,
    button: DiveMouseButton,
    count: u8,
) -> Result<(), String> {
    if let Some(element) = &aimed.element
        && button == DiveMouseButton::Left
        && count == 1
        && !native_input(shared).await
    {
        let client = { shared.lock().await.scene_client.clone() };
        let started = Instant::now();
        let outcome = client.activate(element).await;
        trace::emit(
            "input.sent",
            json!({
                "backend": "atspi",
                "ops": [{ "type": outcome.as_ref().ok(), "element": element.name }],
                "ms": started.elapsed().as_millis() as u64,
                "error": null,
                "refused": outcome.as_ref().err(),
            }),
        );
        if outcome.is_ok() {
            return Ok(());
        }
    }
    send(shared, &[click_op(aimed.point, button, count)], false).await
}

fn click_op((x, y): (f64, f64), button: DiveMouseButton, count: u8) -> DiveInputOp {
    DiveInputOp::PointerClick { x: Some(x), y: Some(y), button, count }
}

/// Confirms that typing will reach `element`, clicking once more if focus did not arrive.
async fn ensure_focus(
    shared: &Arc<Mutex<SharedState>>,
    aimed: &Aimed,
    element: &Element,
) -> Result<(), String> {
    let client = { shared.lock().await.scene_client.clone() };
    let started = Instant::now();
    let mut focused = client.wait_focused(element, FOCUS_TIMEOUT).await;
    let mut retried = false;
    if !focused {
        retried = true;
        press(shared, aimed, DiveMouseButton::Left, 1).await?;
        focused = client.wait_focused(element, FOCUS_TIMEOUT).await;
    }
    let error = (!focused).then(|| format!("\"{}\" did not receive keyboard focus", element.name));
    trace::emit(
        "focus.checked",
        json!({
            "element": element.name,
            "focused": focused,
            "retried": retried,
            "ms": started.elapsed().as_millis() as u64,
            "error": error,
        }),
    );
    error.map_or(Ok(()), Err)
}

/// Types into a focused field and reads it back, so a wrong text is never submitted.
async fn type_into(
    shared: &Arc<Mutex<SharedState>>,
    element: &Element,
    text: &str,
) -> Result<(), String> {
    let client = { shared.lock().await.scene_client.clone() };
    let secret = element.is_password();
    let state = |bit: u32| element.states >> bit & 1 == 1;
    // Old text is replaced in single-line fields only. Never select-all in an editor.
    let replace = state(STATE_SINGLE_LINE) && !state(STATE_MULTI_LINE);
    let select_all = || DiveInputOp::KeyCombo { keys: vec!["ctrl".into(), "a".into()] };
    let typing = || DiveInputOp::TypeText { text: text.to_string() };

    let empty = client.read_text(element).await.is_some_and(|t| t.is_empty());
    let first = if replace && !empty { vec![select_all(), typing()] } else { vec![typing()] };
    send(shared, &first, secret).await?;
    if secret {
        return Ok(());
    }

    let started = Instant::now();
    let mut retried = false;
    let shown = loop {
        let deadline = Instant::now() + TEXT_TIMEOUT;
        let shown = loop {
            let shown = client.read_text(element).await;
            if shown.as_deref().is_none_or(|s| holds_text(s, text, replace)) || Instant::now() >= deadline {
                break shown;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        };
        if shown.as_deref().is_none_or(|s| holds_text(s, text, replace)) || retried || !replace {
            break shown;
        }
        retried = true;
        send(shared, &[select_all(), typing()], false).await?;
    };
    let error = shown.as_deref().filter(|s| !holds_text(s, text, replace)).map(|s| {
        let s: String = s.chars().take(80).collect();
        format!("\"{}\" shows \"{s}\" instead of the requested text; Enter was not pressed", element.name)
    });
    trace::emit(
        "text.checked",
        json!({
            "element": element.name,
            "verified": shown.as_ref().map(|_| error.is_none()),
            "retried": retried,
            "ms": started.elapsed().as_millis() as u64,
            "error": error,
        }),
    );
    error.map_or(Ok(()), Err)
}

/// Compares letters and digits only: fields may reformat what is typed (phone masks, case).
/// In a replaced field the text must come first ("awebcam" is wrong, "webcam pro" can be the
/// app's own completion); only numbers may gain a prefix, such as "R$" or "+55".
fn holds_text(shown: &str, wanted: &str, replaced: bool) -> bool {
    let plain = |s: &str| -> String {
        s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let (shown_plain, wanted_plain) = (plain(shown), plain(wanted));
    if wanted_plain.is_empty() {
        return shown.contains(wanted);
    }
    if !replaced {
        return shown_plain.contains(&wanted_plain);
    }
    shown_plain.starts_with(&wanted_plain)
        || wanted_plain.chars().all(|c| c.is_ascii_digit()) && shown_plain.ends_with(&wanted_plain)
}

fn typed_line(submit: bool) -> String {
    if submit { "typed the text and pressed Enter".into() } else { "typed the text".into() }
}

/// Runs the steps in order and stops at the first failure.
pub async fn run_steps(
    shared: &Arc<Mutex<SharedState>>,
    raw: &[Value],
    reason: Option<String>,
    space: Option<&str>,
) -> Report {
    if raw.is_empty() || raw.len() > MAX_STEPS {
        return Report::fail(format!("ops must have 1 to {MAX_STEPS} steps"));
    }
    let steps: Vec<Step> = match raw.iter().map(parse_step).collect() {
        Ok(steps) => steps,
        Err(err) => return Report::fail(err),
    };
    {
        let wm = fresh_wm(shared).await;
        let mut st = shared.lock().await;
        if st.status.mode != DiveMode::Act {
            return Report::fail("Guide mode is on: switch the HUD to Act mode to allow control");
        }
        if let Some(win) = focused_window(&wm)
            && is_window_blocked(&win.app_id, &win.title, &st.config)
        {
            return Report::fail(format!("'{}' is on the sensitive-app blocklist", win.app_id));
        }
        st.status.phase = DivePhase::Acting;
        if let Some(detail) = reason.clone() {
            let _ = st
                .events_tx
                .send(DaemonEvent::StepLog { step: StepEntry { kind: "act".into(), detail } });
        }
        st.broadcast_status();
    }

    let before = scene_for_lookup(shared, &fresh_wm(shared).await).await;
    let mut intent = Vec::with_capacity(steps.len());
    for step in &steps {
        intent.push(describe(shared, step).await);
    }
    {
        let mut st = shared.lock().await;
        if let Err(err) = st.turn_guard.admit(&intent, before.signature()) {
            trace::emit("guard.refused", json!({ "intent": intent, "error": err }));
            return Report { scene: Some(before), ..Report::fail(err) };
        }
    }

    let mut report = Report::default();
    let mut last_click: Option<Aimed> = None;
    for step in &steps {
        match run_step(shared, step, reason.as_deref(), space, &mut last_click).await {
            Ok(line) => report.done.push(line),
            Err(err) => {
                report.error = Some(err);
                break;
            }
        }
    }
    let cache = { shared.lock().await.screen_cache.clone() };
    cache.invalidate().await;

    // Give the app a moment to react, then describe what is on screen now.
    tokio::time::sleep(Duration::from_millis(220)).await;
    let after = refresh_scene(shared, "after_action").await;
    let changed = after.change_since(&before);
    trace::emit("action.effect", json!({ "intent": intent, "changed": changed, "title": after.title }));
    shared.lock().await.turn_guard.last =
        Some(LastBatch { intent, screen: after.signature(), error: report.error.clone() });
    report.changed = Some(changed);
    report.scene = Some(after);
    report
}

/// Names a step by what it does, not by element id: ids change with every scene.
async fn describe(shared: &Arc<Mutex<SharedState>>, step: &Step) -> String {
    let client = { shared.lock().await.scene_client.clone() };
    let name = |at: &Target| {
        let (at, client) = (at.clone(), client.clone());
        async move {
            match at.element {
                Some(id) => match client.lookup(id).await {
                    Some((_, e)) => format!("{} {:?}", e.role, e.name),
                    None => at.label(),
                },
                None => at.label(),
            }
        }
    };
    match step {
        Step::Click { at, button, count } => format!("click {button:?}x{count} {}", name(at).await),
        Step::Hover { at } => format!("hover {}", name(at).await),
        Step::Scroll { at, dx, dy } => format!("scroll {dx},{dy} {}", name(at).await),
        Step::Type { at, submit, .. } => format!("type submit={submit} {}", name(at).await),
        Step::Keys { keys } => format!("keys {}", keys.join("+")),
    }
}

async fn run_step(
    shared: &Arc<Mutex<SharedState>>,
    step: &Step,
    reason: Option<&str>,
    space: Option<&str>,
    last_click: &mut Option<Aimed>,
) -> Result<String, String> {
    let name_of = |aimed: &Aimed, at: &Target| {
        aimed.element.as_ref().map_or_else(|| at.label(), |e| e.name.clone())
    };
    match step {
        Step::Click { at, button, count } => {
            let aimed = resolve(shared, at, space).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), true).await;
            press(shared, &aimed, *button, *count).await?;
            *last_click = Some(aimed);
            Ok(format!("clicked \"{name}\""))
        }
        Step::Hover { at } => {
            let aimed = resolve(shared, at, space).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), false).await;
            let (x, y) = aimed.point;
            send(shared, &[DiveInputOp::PointerMoveAbs { x, y }], false).await?;
            Ok(format!("pointed at \"{name}\""))
        }
        Step::Scroll { at, dx, dy } => {
            let point = if at.is_empty() {
                let st = shared.lock().await;
                focused_window(&st.wm_state).map(|w| {
                    (
                        f64::from(w.x) + f64::from(w.width) * 0.5,
                        f64::from(w.y) + f64::from(w.height) * 0.55,
                    )
                })
            } else {
                Some(resolve(shared, at, space).await?.point)
            };
            let (x, y) = point.ok_or("no focused window to scroll")?;
            show_cursor(shared, (x, y), reason.unwrap_or("Scroll"), false).await;
            let ops = [
                DiveInputOp::PointerMoveAbs { x, y },
                DiveInputOp::PointerScroll { dx: *dx, dy: *dy },
            ];
            send(shared, &ops, false).await?;
            Ok("scrolled".into())
        }
        Step::Type { at, text, submit } => {
            if !at.is_empty() {
                let aimed = resolve(shared, at, space).await?;
                show_cursor(shared, aimed.point, reason.unwrap_or("Typing"), true).await;
                press(shared, &aimed, DiveMouseButton::Left, 1).await?;
                *last_click = Some(aimed);
            }
            let typing = DiveInputOp::TypeText { text: text.clone() };
            let enter = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
            let field = last_click.as_ref().and_then(|aimed| {
                aimed.element.as_ref().filter(|e| e.is_editable()).map(|e| (aimed, e))
            });
            let Some((aimed, element)) = field else {
                // No tree to ask: give the app time to move focus after the click.
                if last_click.is_some() {
                    tokio::time::sleep(Duration::from_millis(140)).await;
                }
                let ops = if *submit { vec![typing, enter] } else { vec![typing] };
                send(shared, &ops, false).await?;
                return Ok(typed_line(*submit));
            };
            ensure_focus(shared, aimed, element).await?;
            type_into(shared, element, text).await?;
            if *submit {
                send(shared, &[enter], false).await?;
            }
            Ok(typed_line(*submit))
        }
        Step::Keys { keys } => {
            send(shared, &[DiveInputOp::KeyCombo { keys: keys.clone() }], false).await?;
            Ok(format!("pressed {}", keys.join("+")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ids_as_numbers_or_strings() {
        for raw in [json!({"type":"click","element":3042}), json!({"type":"click","element":"3042"})] {
            let Step::Click { at, count, .. } = parse_step(&raw).unwrap() else { panic!() };
            assert_eq!((at.element, count), (Some(3042), 1));
        }
    }

    #[test]
    fn accepts_the_older_coordinate_ops() {
        let step = parse_step(&json!({"type":"pointer_click","x":420,"y":185})).unwrap();
        let Step::Click { at, .. } = step else { panic!() };
        assert_eq!(at.point, Some((420.0, 185.0)));
    }

    #[test]
    fn explains_what_is_missing() {
        assert!(parse_step(&json!({"type":"click"})).unwrap_err().contains("element"));
        assert!(parse_step(&json!({"type":"type_text"})).unwrap_err().contains("text"));
        assert!(parse_step(&json!({"type":"teleport"})).unwrap_err().contains("teleport"));
    }

    #[test]
    fn guard_stops_a_click_loop_but_allows_real_progress() {
        let click = vec!["click Leftx1 link \"Criar conta\"".to_string()];
        let mut guard = TurnGuard::default();
        assert!(guard.admit(&click, 1).is_ok());
        let ran = |error: Option<&str>| {
            Some(LastBatch { intent: click.clone(), screen: 2, error: error.map(String::from) })
        };
        guard.last = ran(Some("covered by a dialog"));
        let refusal = guard.admit(&click, 2).unwrap_err();
        assert!(refusal.contains("NOT done") && refusal.contains("covered by a dialog"));
        guard.last = ran(None);
        assert!(guard.admit(&click, 2).unwrap_err().contains("already done"));
        // "Next page" pressed again after the page really changed is legitimate.
        assert!(guard.admit(&click, 3).is_ok());
        assert!(guard.admit(&["keys Return".to_string()], 2).is_ok());
    }

    #[test]
    fn guard_limits_batches_per_request() {
        let mut guard = TurnGuard::default();
        for i in 0..MAX_BATCHES_PER_TURN {
            assert!(guard.admit(&[format!("step {i}")], i as u64).is_ok());
        }
        assert!(guard.admit(&["one more".to_string()], 99).unwrap_err().contains("stopped"));
    }

    #[test]
    fn read_back_accepts_masks_and_rejects_garbage() {
        assert!(holds_text("webcam", "webcam", true));
        assert!(holds_text("webcam full hd", "webcam", true));
        assert!(holds_text("+55 (11) 98888-7777", "11988887777", true));
        assert!(holds_text("Câmera HD", "câmera hd", true));
        assert!(holds_text("old line\nnew line", "new line", false));
        // Traced live: a lost Ctrl turned select-all into a typed "a".
        assert!(!holds_text("awebcam", "webcam", true));
        assert!(!holds_text("webca", "webcam", true));
        assert!(!holds_text("", "webcam", true));
        assert!(!holds_text("ok", "!?", true));
    }

    #[test]
    fn typing_can_carry_its_own_target_and_submit() {
        let raw = json!({"type":"type_text","element":1007,"text":"webcam","submit":true});
        let Step::Type { at, text, submit } = parse_step(&raw).unwrap() else { panic!() };
        assert_eq!((at.element, text.as_str(), submit), (Some(1007), "webcam", true));
    }
}
