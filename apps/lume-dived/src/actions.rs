// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns "click the search box and type X" into verified input.
//!
//! Every pointer step goes through the same pipeline, and every stage is traced:
//! 1. **resolve** the target: scene element id → exact name → visual specialist → raw point
//! 2. **re-check** it live: moved? scrolled away? covered by something?
//! 3. **act** through `lume-comp`
//! 4. **confirm**: text is only typed after the intended field owns keyboard focus, and Enter
//!    is only pressed after the field was read back and holds that text. What was not read back is
//!    reported as [`Typed::Unchecked`], never as done
//!
//! The voice model acts like a person: a few steps at a time, single keys and no shortcuts, the
//! address bar only for addresses, and it stops between two steps when the user speaks.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::{DaemonEvent, DivePhase, StepEntry};
use lume_dive_core::safety::is_window_blocked;
use lume_wm::{DiveInputOp, DiveMode, DiveMouseButton, WmState, WmWindow};
use lume_dive_core::config::DiveConfig;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::brake::{Action, Brake, Touch};
use crate::capture::{CapturedFrame, capture_screen};
use crate::daemon::{DIVE_OFF, STOPPED, SharedState, as_task, dispatch_ops, input_target, remap_point, task_gen, update_wm_state};
use crate::confirm::{self, Setting, Subject};
use crate::glide::{self, Pace, Reach};
use crate::look::MARK_BASE;
use lume_dive_core::keys;
use crate::risk::{self, Around, Kind, Link, Press, Verdict};
use crate::scene::{Element, STATE_EDITABLE, STATE_MULTI_LINE, Scene, SceneClient, Terminal, Under, scene_event};
use crate::trace;

/// Resolution sent to the visual specialist. Windows up to this size are sent 1:1.
pub const AIM_CAPTURE_DIM: u32 = 1536;
/// A scene younger than this can be reused to look up a name.
const SCENE_FRESH: Duration = Duration::from_millis(1500);
const FOCUS_TIMEOUT: Duration = Duration::from_millis(350);
/// How long the text of a field must stand still before it counts as what the field holds.
const TEXT_QUIET: Duration = Duration::from_millis(400);
/// The same while the text is still on its way: a page that is busy shows nothing of it for long, and
/// then a part at a time.
const TEXT_ARRIVES: Duration = Duration::from_secs(5);
const TEXT_GROWS: Duration = Duration::from_millis(1500);
/// A field that keeps changing is not watched for longer than this, and a while more for every letter:
/// a slow page took 11.6 s for 7000 of them.
const TEXT_MOST: Duration = Duration::from_secs(15);
const LETTER_MOST: Duration = Duration::from_millis(5);
/// Steps in one batch of the voice model: three moves of a game, a click on the cell and its key each.
/// It stops between any two of them when the user speaks.
pub(crate) const MAX_STEPS: usize = 6;
/// Other programs on MCP fill whole boards and forms, two steps per field.
const MAX_AGENT_STEPS: usize = 240;
/// Batches for one request of the user. A whole game is one request, one move per batch.
const MAX_BATCHES_PER_TURN: usize = 80;
const MAX_AGENT_BATCHES: usize = 120;
const PICTURE_TIMEOUT: Duration = Duration::from_millis(1500);
/// Time an app gets to react before the first look.
const FIRST_LOOK: Duration = Duration::from_millis(220);
const LOOK_EVERY: Duration = Duration::from_millis(90);
/// Failures in a row after which the assistant must stop and tell the user.
const MAX_FAILURES: usize = 3;

/// What was already done for the current request. A model that sees no visible change tends to
/// repeat the same click forever (traced live: 8 identical clicks), which could submit a form
/// eight times, so repetition is stopped here and not only asked for in the prompt.
#[derive(Debug, Default)]
pub struct TurnGuard {
    actor: Actor,
    batches: usize,
    failures: usize,
    last: Option<LastBatch>,
    /// Buttons that were pressed because the user named them, which counts once per request.
    pub(crate) told: Vec<String>,
}

#[derive(Debug)]
struct LastBatch {
    /// The steps by what they mean: element ids change with every scene.
    intent: Vec<String>,
    /// Signature of the screen it left behind.
    screen: u64,
    error: Option<String>,
}

/// Who acts: the voice model, or another program through MCP, which sees for itself what happened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Actor {
    #[default]
    Voice,
    Agent,
}

impl TurnGuard {
    pub fn for_agent() -> Self {
        Self { actor: Actor::Agent, ..Self::default() }
    }

    /// Refuses the batch when it would repeat the previous one on an unchanged screen.
    fn admit(&mut self, intent: &[String], screen: u64) -> Result<(), String> {
        let most = if self.actor == Actor::Agent { MAX_AGENT_BATCHES } else { MAX_BATCHES_PER_TURN };
        if self.batches >= most {
            return Err(format!(
                "stopped: {most} action batches for one request. Tell the user where it got stuck"
            ));
        }
        // A model that changes the target a little each time never repeats itself exactly (traced
        // live: 11 failed clicks in 18 s, each announced out loud).
        if self.failures >= MAX_FAILURES {
            let why = self.last.as_ref().and_then(|l| l.error.as_deref()).unwrap_or("unknown reason");
            return Err(format!(
                "stopped: {MAX_FAILURES} attempts in a row failed, the last one because: {why}. \
                 Do not act again; tell the user in one sentence what did not work"
            ));
        }
        // Scrolling again by the same amount is how one goes on, and it reports when nothing moved.
        let scrolls = intent.iter().all(|step| step.starts_with("scroll "));
        // Same for a key pressed twice in a game, which the list does not show.
        if !scrolls
            && self.actor == Actor::Voice
            && let Some(last) = &self.last
            && last.intent == intent
            && last.screen == screen
        {
            // Telling a failure apart matters: "already done" made the assistant announce a
            // search that never happened.
            return Err(match &last.error {
                None => "already done: this exact action ran a moment ago and the screen is the same. \
                         Do not repeat it; tell the user what was done"
                    .into(),
                // An answer of the user is not something to try another way.
                Some(error) if confirm::is_final(error) => error.clone(),
                Some(error) => format!(
                    "NOT done: this exact action failed a moment ago ({error}) and the screen is the same. \
                     Try a different way, or tell the user it did not work and why"
                ),
            });
        }
        self.batches += 1;
        Ok(())
    }

    fn record(&mut self, batch: LastBatch) {
        self.failures = if batch.error.is_some() { self.failures + 1 } else { 0 };
        self.last = Some(batch);
    }
}

const STATE_FOCUSED: u32 = 12;
const STATE_SINGLE_LINE: u32 = 26;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    pub element: Option<u32>,
    /// What the model believes the element is called. A wrong id is noticed by it.
    pub name: Option<String>,
    pub text: Option<String>,
    pub point: Option<(f64, f64)>,
    /// Row and column of a cell, from 1, when `element` is a grid of `dive_look`.
    pub cell: Option<(u32, u32)>,
}

impl Target {
    fn is_empty(&self) -> bool {
        self.element.is_none() && self.text.is_none() && self.point.is_none()
    }

    fn label(&self) -> String {
        match (&self.text, self.element, self.point) {
            (Some(t), _, _) => t.clone(),
            (_, Some(id), _) => match self.cell {
                Some((row, col)) => format!("#{id} row {row} col {col}"),
                None => format!("#{id}"),
            },
            (_, _, Some((x, y))) => format!("({x:.0},{y:.0})"),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Click { at: Target, button: DiveMouseButton, count: u8 },
    Hover { at: Target },
    Scroll { at: Target, reach: Reach, pace: Pace },
    Type { at: Target, text: String, submit: bool },
    Keys { keys: Vec<String> },
}

/// Joins scrolls that follow each other: a model that wants a gradual scroll asks for ten small
/// ones, which would speed up and brake ten times.
fn join_scrolls(steps: Vec<Step>) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::with_capacity(steps.len());
    for step in steps {
        if let (
            Some(Step::Scroll { at, reach: Reach::By { dx, dy }, pace }),
            Step::Scroll { at: next_at, reach: Reach::By { dx: more_x, dy: more_y }, pace: next_pace },
        ) = (out.last_mut(), &step)
            && pace == next_pace
            && (next_at.is_empty() || at == next_at)
            && *dx * more_x >= 0.0
            && *dy * more_y >= 0.0
        {
            *dx += more_x;
            *dy += more_y;
            continue;
        }
        out.push(step);
    }
    out
}

/// Parses one step leniently (models send ids as strings) but explains every rejection,
/// because the message goes back to the model so it can correct itself.
pub fn parse_step(raw: &Value) -> Result<Step, String> {
    // "NaN" and "inf" parse as numbers: no step may carry them to the compositor.
    let number = |key: &str| {
        raw[key]
            .as_f64()
            .or_else(|| raw[key].as_str().and_then(|s| s.trim().parse().ok()))
            .filter(|n: &f64| n.is_finite())
    };
    let text =
        |key: &str| raw[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let at = Target {
        element: number("element").filter(|n| *n >= 0.0).map(|n| n as u32),
        name: text("name"),
        text: text("target"),
        point: number("x").zip(number("y")),
        cell: number("row").zip(number("col")).map(|(r, c)| (r.max(0.0) as u32, c.max(0.0) as u32)),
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
            let reach = match raw["to"].as_str().unwrap_or_default() {
                "end" | "bottom" => Reach::End,
                "start" | "top" => Reach::Start,
                "" if dx.hypot(dy) >= 1.0 => Reach::By { dx, dy },
                "" => return Err("scroll needs `dy` in pixels (positive = down), or `to`: \"end\" or \"start\"".into()),
                other => return Err(format!("scroll cannot go `to` \"{other}\": use \"end\" or \"start\"")),
            };
            Ok(Step::Scroll { at, reach, pace: Pace::parse(raw["speed"].as_str()) })
        }
        "type_text" | "type" => {
            let text = raw["text"].as_str().unwrap_or_default().to_string();
            if text.is_empty() {
                return Err("type_text needs a non-empty `text`".into());
            }
            Ok(Step::Type { at, text, submit: raw["submit"].as_bool().unwrap_or(false) })
        }
        "key" if raw["key"].is_string() => {
            let key = text("key").ok_or("key needs `key`, for example \"Enter\" or \"7\"")?;
            Ok(Step::Keys { keys: vec![key] })
        }
        "key_combo" | "keys" | "key" => {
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

/// Why the voice model may not press `keys`: a person at the screen clicks and types.
pub(crate) fn shortcut(keys: &[String]) -> Option<String> {
    // A capital goes with its shift, and is one key. What has no name here is turned down later, by itself.
    let letter = matches!(keys, [key] if key.trim().chars().count() == 1);
    let one = match key_names(keys).as_deref() {
        Some([name]) => !["ctrl", "shift", "alt", "altgr", "super"].contains(&name.as_str()),
        Some(_) => false,
        None => keys.len() == 1 && !keys[0].contains('+'),
    };
    let mixed = !letter && !one;
    mixed.then(|| {
        format!(
            "keyboard shortcuts are off ({}): press ONE key per step, or click on the screen like a person",
            keys.join("+")
        )
    })
}

/// Whether `text` is just the address of a site. Search addresses put together by the model are
/// a shortcut: a person uses the search field of the site.
fn is_address(text: &str) -> bool {
    let text = text.trim();
    let bare = text.split("://").last().unwrap_or(text);
    !text.is_empty()
        && !text.chars().any(|c| c.is_whitespace() || matches!(c, '?' | '=' | '&'))
        && (text.contains("://") || bare.contains('.') || bare.starts_with("localhost"))
}

pub(crate) fn is_browser(app_id: &str) -> bool {
    let app = app_id.to_lowercase();
    ["firefox", "chrom", "brave", "vivaldi", "edge", "librewolf", "zen", "opera", "epiphany"]
        .iter()
        .any(|b| app.contains(b))
}

/// A target resolved to one global point, with the evidence for it.
#[derive(Debug, Clone)]
struct Aimed {
    point: (f64, f64),
    element: Option<Element>,
    method: String,
    hit_test: &'static str,
}

/// What is known about a text that was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    /// The field was read back and holds the text, once.
    Checked,
    /// The field was read back and holds something else.
    Different,
    /// It was sent, and nobody knows what came of it: a password, which is never read, a field that
    /// cannot be read or is empty again, or an app without an accessibility tree.
    Unchecked,
}

#[derive(Debug, Default)]
pub struct Report {
    pub error: Option<String>,
    /// One entry for each `type_text` step that sent its text, in order. When the batch broke off
    /// after typing, the last entry is of the step that failed and has no line in `done`.
    pub typed: Vec<Typed>,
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
    let scene = read_scene(shared, &wm).await;
    trace::emit("scene.built", scene_event(&scene, trigger));
    scene
}

async fn read_scene(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Arc<Scene> {
    let (client, blocked) = {
        let st = shared.lock().await;
        let blocked = focused_window(wm)
            .is_some_and(|w| is_window_blocked(&w.app_id, &w.title, &st.config));
        (st.scene_client.clone(), blocked)
    };
    // Sensitive windows are never read, not even their labels.
    let scene = if blocked {
        client.build(&WmState::default()).await
    } else {
        client.build(wm).await
    };
    shared.lock().await.scene_built_at = Some(Instant::now());
    scene
}

/// The picture `dive_look` asks about, and the window it shows. Refused when the user turned
/// looking off or something private is in it.
pub async fn eyes_picture(shared: &Arc<Mutex<SharedState>>) -> Result<(CapturedFrame, String), String> {
    let wm = fresh_wm(shared).await;
    let config = { shared.lock().await.config.clone() };
    let win = focused_window(&wm).ok_or("no focused window")?;
    if !config.share_pictures {
        return Err("looking at the screen is turned off in the HUD (Picture)".into());
    }
    if is_window_blocked(&win.app_id, &win.title, &config) || covers_private(&wm, win, &config) {
        return Err("a private window is on screen, so Dive does not look".into());
    }
    let started = Instant::now();
    let capture = capture_screen(&wm, &config, Some(&win.id), Some(AIM_CAPTURE_DIM));
    let (scene, capture) = tokio::join!(read_scene(shared, &wm), tokio::time::timeout(PICTURE_TIMEOUT, capture));
    let frame = match capture {
        Ok(Ok(frame)) => frame,
        Ok(Err(err)) => {
            trace::emit("picture.failed", json!({ "error": err, "ms": started.elapsed().as_millis() as u64 }));
            return Err(format!("no picture: {err}"));
        }
        Err(_) => {
            trace::emit("picture.failed", json!({ "error": "timed out", "ms": started.elapsed().as_millis() as u64 }));
            return Err("no picture: timed out".into());
        }
    };
    let frame = keep_public(shared, &scene, Some(frame), "look").await.ok_or("a private tab is open, so Dive does not look")?;
    Ok((frame, win.id.clone()))
}

/// Whether a window the user wants kept private is in the picture of `win`. The capture is of a
/// region of the screen, so anything floating above is in it too.
fn covers_private(wm: &WmState, win: &WmWindow, config: &DiveConfig) -> bool {
    wm.windows.iter().any(|w| {
        is_window_blocked(&w.app_id, &w.title, config)
            && !w.minimized
            && w.workspace_id == win.workspace_id
            && w.x < win.x + win.width
            && win.x < w.x + w.width
            && w.y < win.y + win.height
            && win.y < w.y + w.height
    })
}

/// Whether a password manager is open in a tab or side bar of the window `scene` reads: no picture
/// of it goes to a model.
pub fn private_tab(scene: &Scene, config: &DiveConfig) -> bool {
    scene.shows_tab(|name| is_window_blocked(name, name, config))
}

/// Drops a picture with a password manager open in a tab or side bar, and files the others.
async fn keep_public(
    shared: &Arc<Mutex<SharedState>>,
    scene: &Scene,
    picture: Option<CapturedFrame>,
    trigger: &str,
) -> Option<CapturedFrame> {
    let frame = picture?;
    let config = { shared.lock().await.config.clone() };
    if private_tab(scene, &config) {
        trace::emit("picture.failed", json!({ "error": "a private tab is open" }));
        return None;
    }
    trace::picture(&frame, trigger, config.keep_pictures);
    Some(frame)
}

/// How much of the page a step may change, which decides how long to wait for it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Expect {
    /// Often nothing visible: a key, a click on a plain button.
    Little,
    /// A link may open a page.
    Link,
    /// Enter in a search field: something has to happen.
    Page,
    /// An app or a page that was just started.
    Window,
}

/// Waits for the window or page that `dive_open` asked for and says what came up.
pub async fn after_opening(shared: &Arc<Mutex<SharedState>>, before: &Scene) -> String {
    let after = settle(shared, before, Expect::Window).await;
    trace::emit("scene.built", scene_event(&after, "after_opening"));
    if after.window_id == before.window_id && after.title == before.title {
        return "it was started, but no new window or page is there yet".into();
    }
    after.change_since(before)
}

/// The focused window as it is now, to compare with later.
pub async fn scene_now(shared: &Arc<Mutex<SharedState>>) -> Arc<Scene> {
    let wm = fresh_wm(shared).await;
    read_scene(shared, &wm).await
}

/// Waits until the app has reacted and a page that started to load is there. Acting on a page that
/// is on its way out cost a search in real use: the field was "not visible on this window".
async fn settle(shared: &Arc<Mutex<SharedState>>, before: &Scene, expect: Expect) -> Arc<Scene> {
    let started = Instant::now();
    let take = || async {
        let wm = fresh_wm(shared).await;
        read_scene(shared, &wm).await
    };
    tokio::time::sleep(FIRST_LOOK).await;
    let mut scene = take().await;
    let patience = Duration::from_millis(match expect {
        Expect::Little => 0,
        Expect::Link => 800,
        Expect::Page => 2500,
        Expect::Window => 5000,
    });
    let reacted = |now: &Scene| {
        now.loading
            || now.title != before.title
            || now.window_id != before.window_id
            // Suggestions below a field come and go by themselves.
            || now.appeared_since(before).len() > if expect == Expect::Page { 3 } else { 0 }
    };
    while !reacted(&scene) && started.elapsed() < patience {
        tokio::time::sleep(LOOK_EVERY).await;
        scene = take().await;
    }
    if !scene.loading && scene.content() == before.content() {
        return scene;
    }
    // Two equal looks in a row, but a page with a clock or a carousel never gets there.
    let give_up = started + Duration::from_secs(6);
    let mut calm_by = Instant::now() + Duration::from_millis(600);
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        let next = take().await;
        let calm = next.content() == scene.content();
        let now = Instant::now();
        if next.loading {
            calm_by = now + Duration::from_millis(600);
        }
        scene = next;
        if !scene.loading && (calm || now >= calm_by) || now >= give_up {
            return scene;
        }
    }
}

pub async fn scene_for_lookup(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Arc<Scene> {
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
    let reveal = Action::Element { element, touch: Touch::Reveal };
    let brake = Brake::admit(shared, &reveal).await?.brake;
    let live = client.resolve_live(scene, element, wm, Some(&brake)).await?;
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
    if private_tab(scene, &config) {
        return Err("a private tab is open, so Dive does not look".into());
    }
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
    let client = { shared.lock().await.scene_client.clone() };
    if let Some(element) = client.element_under(scene, wm, (x, y)).await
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
    if let Some(id) = target.element.filter(|id| *id > MARK_BASE) {
        let window = focused_window(wm).map(|w| w.id.as_str());
        let (point, label) = shared.lock().await.marks.point(id, target.cell, window)?;
        if target.cell.is_none() {
            // A mark on a known button clicks the button itself. A cell is never a button.
            let scene = scene_for_lookup(shared, wm).await;
            if let Some(element) = client.element_under(&scene, wm, point).await
                && element.rect.w * element.rect.h < 60_000.0
                && let Ok(aimed) = aim_at_element(shared, &scene, &element, wm, "look+snap").await
            {
                return Ok(aimed);
            }
        }
        let method = if target.cell.is_some() { "look:cell" } else { "look:mark" };
        trace::emit("aim.mark", json!({ "id": id, "label": label, "point": point }));
        return Ok(Aimed { point, element: None, method: method.into(), hit_test: "unknown" });
    }
    if let Some(id) = target.element {
        match client.lookup(id).await {
            Some((_, element)) if target.name.as_ref().is_some_and(|name| !element.is_called(name)) => {
                let name = target.name.as_deref().unwrap_or_default();
                let scene = scene_for_lookup(shared, wm).await;
                let Some(meant) = scene.find_by_name(name).cloned() else {
                    return Err(format!(
                        "element {id} is \"{}\", not \"{name}\". Choose again from the list",
                        element.name
                    ));
                };
                return aim_at_element(shared, &scene, &meant, wm, "element+renamed").await;
            }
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
                // An id from an older screen: the same name on this one is what was meant.
                if let Some(name) = &target.name {
                    let scene = scene_for_lookup(shared, wm).await;
                    if let Some(meant) = scene.find_by_name(name).cloned() {
                        return aim_at_element(shared, &scene, &meant, wm, "name+old-id").await;
                    }
                }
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
    let epoch = task_gen(shared).await;
    let mut st = shared.lock().await;
    if !st.may_act(epoch) {
        // The step was stopped while its target was looked up, and does not even look like acting.
        return;
    }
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

/// Sends input and traces it. Typed text never reaches the trace: a field that does not say it is
/// a password (web apps, Electron, "show password") may still hold one.
async fn send(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp]) -> Result<(), String> {
    let started = Instant::now();
    let outcome = dispatch_ops(shared, ops).await;
    trace::emit(
        "input.sent",
        json!({
            "backend": outcome.as_ref().ok(),
            "ops": trace::without_typing(&json!(ops)),
            "ms": started.elapsed().as_millis() as u64,
            "error": outcome.as_ref().err(),
        }),
    );
    outcome.map(|_| ())
}

async fn press(
    shared: &Arc<Mutex<SharedState>>,
    aimed: &Aimed,
    button: DiveMouseButton,
    count: u8,
) -> Result<(), String> {
    let click = [click_op(aimed.point, button, count)];
    presses_once(&click)?;
    tokio::time::sleep(until_apart(shared, Some(aimed.point)).await).await;
    // What is refused does not even move the pointer.
    if gate_ahead(shared, &click).await? {
        // Nor what the user is asked about first: the pointer comes after their yes, see `dispatch_ops`.
        return send(shared, &click).await;
    }
    // A page can change when the pointer comes: it comes first, and the look that counts is after it.
    send(shared, &[DiveInputOp::PointerMoveAbs { x: aimed.point.0, y: aimed.point.1 }]).await?;
    tokio::time::sleep(PAGE_REACTS).await;
    let meant = MEANT.try_with(Clone::clone).unwrap_or_default();
    meaning(Meant { pointer_came: true, ..meant }, send(shared, &click)).await
}

/// The move that brings the pointer to where `ops` click, when that is all they do.
pub(crate) fn pointer_first(ops: &[DiveInputOp]) -> Option<[DiveInputOp; 1]> {
    match ops {
        [DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. }] => Some([DiveInputOp::PointerMoveAbs { x: *x, y: *y }]),
        _ => None,
    }
}

/// How long a page gets to answer the pointer, a few frames.
pub(crate) const PAGE_REACTS: Duration = Duration::from_millis(60);

fn click_op((x, y): (f64, f64), button: DiveMouseButton, count: u8) -> DiveInputOp {
    DiveInputOp::PointerClick { x: Some(x), y: Some(y), button, count }
}

/// Confirms that typing will reach `element`. If focus did not arrive, asks the app for it: a
/// second click in the same place would be a double click, which maximizes a window by its titlebar.
async fn ensure_focus(
    shared: &Arc<Mutex<SharedState>>,
    element: &Element,
) -> Result<(), String> {
    let client = { shared.lock().await.scene_client.clone() };
    let started = Instant::now();
    let mut focused = client.wait_focused(element, FOCUS_TIMEOUT).await;
    let mut retried = false;
    if !focused {
        retried = true;
        let focus = Action::Element { element, touch: Touch::Focus };
        client.focus(element, &Brake::admit(shared, &focus).await?.brake).await;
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

/// Sends a text and notes it as sent, also when an error may have come after a part of it. Not when
/// `lume-comp` says that it cannot type it in this app: then nothing was typed, and that is final.
async fn send_text(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp], typed: &mut Vec<Typed>) -> Result<(), String> {
    let sent = send(shared, ops).await;
    if !sent.as_ref().is_err_and(|err| err.contains(NOT_TYPEABLE)) {
        typed.push(Typed::Unchecked);
    }
    sent
}

/// The reason of `lume-comp` for a text with characters an X11 app would get wrong.
const NOT_TYPEABLE: &str = "text_not_typeable";

/// Types into a focused field and reads it back. `typed` gets what is known about the text as soon as
/// it is sent. `Ok` when the step may go on, which for `submit` means that Enter may be pressed.
async fn type_into(
    shared: &Arc<Mutex<SharedState>>,
    element: &Element,
    text: &str,
    submit: bool,
    typed: &mut Vec<Typed>,
) -> Result<Typed, String> {
    let client = { shared.lock().await.scene_client.clone() };
    let secret = element.is_password();
    // Old text is replaced in single-line fields only. Never select-all in an editor.
    let replace = takes_one_line(element);
    if text.split('\n').any(has_keys) || !takes_many_lines(element) && text.contains('\n') {
        return Err(ONE_FIELD_PER_STEP.into());
    }
    if text.contains('\n') && client.runs_code(element).await {
        return Err(NO_LINE_BREAK.into());
    }
    let select_all = || DiveInputOp::KeyCombo { keys: vec!["ctrl".into(), "a".into()] };
    // Shift+Enter: a plain one sends what is there in a chat.
    let typing = || {
        let mut ops = Vec::new();
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                ops.push(DiveInputOp::KeyCombo { keys: vec!["shift".into(), "Return".into()] });
            }
            if !line.is_empty() {
                ops.push(DiveInputOp::TypeText { text: line.to_string() });
            }
        }
        ops
    };

    let mut before = if secret { None } else { client.read_text(element).await };
    if submit && !secret && before.is_none() {
        return Err(CANNOT_CHECK.into());
    }
    let empty = before.as_deref().is_some_and(str::is_empty);
    // Reading took a moment, in which the page may have moved the focus.
    if !client.wait_focused(element, Duration::ZERO).await {
        return Err(format!("\"{}\" did not receive keyboard focus", element.name));
    }
    let mut first = typing();
    if replace && !empty {
        first.insert(0, select_all());
    }
    send_text(shared, &first, typed).await?;

    let started = Instant::now();
    let mut retried = false;
    let (outcome, error) = loop {
        if secret {
            let focused = client.wait_focused(element, Duration::ZERO).await;
            break (Typed::Unchecked, (!focused).then(|| lost_focus(&element.name)));
        }
        let Some(read) = settled_text(shared, element, text, before.as_deref()).await else {
            break (Typed::Unchecked, Some(STOPPED_TYPING.into()));
        };
        let focused = client.wait_focused(element, Duration::ZERO).await;
        let holds_other = read.shown.as_deref().is_some_and(|s| !s.is_empty());
        if read.holds {
            break (Typed::Checked, (submit && !focused).then(|| lost_focus(&element.name)));
        }
        if !focused {
            // The rest of the text went wherever the keyboard is now, and so would another try.
            let known = if holds_other { Typed::Different } else { Typed::Unchecked };
            break (known, Some(lost_focus(&element.name)));
        }
        let Some(shown) = read.shown else {
            break (Typed::Unchecked, submit.then(|| CHECK_BEFORE_ENTER.into()));
        };
        if read.but_signs {
            // Typing it again would cut it again.
            break (Typed::Unchecked, submit.then(|| CHECK_BEFORE_ENTER.into()));
        }
        // The page may be slow, and a field that emptied itself took the text (a race, a list of
        // tags): it is not typed again.
        if read.coming || shown.is_empty() {
            break (Typed::Unchecked, submit.then(|| CHECK_BEFORE_ENTER.into()));
        }
        if retried || !replace {
            break (Typed::Different, Some(not_shown(&element.name, &shown)));
        }
        retried = true;
        before = Some(shown);
        let mut again = typing();
        again.insert(0, select_all());
        send(shared, &again).await?;
    };
    if let Some(last) = typed.last_mut() {
        *last = outcome;
    }
    trace::emit(
        "text.checked",
        json!({
            "element": element.name,
            "verified": match outcome {
                Typed::Checked => Some(true),
                Typed::Different => Some(false),
                Typed::Unchecked => None,
            },
            "retried": retried,
            "ms": started.elapsed().as_millis() as u64,
            "error": error,
        }),
    );
    error.map_or(Ok(outcome), Err)
}

/// Types where nothing says who has the keyboard: what is there stays, and nobody reads the text back.
async fn typed_blind(shared: &Arc<Mutex<SharedState>>, text: &str, submit: bool, window: &Option<String>, typed: &mut Vec<Typed>) -> Result<Typed, String> {
    if submit {
        return Err(CANNOT_CHECK.into());
    }
    let mut ops = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            ops.push(DiveInputOp::KeyCombo { keys: vec!["shift".into(), "Return".into()] });
        }
        if !line.is_empty() {
            ops.push(DiveInputOp::TypeText { text: line.to_string() });
        }
    }
    let meant = Meant { window: window.clone(), ..Meant::default() };
    meaning(meant, send_text(shared, &ops, typed)).await?;
    Ok(Typed::Unchecked)
}

/// A field that holds one line: its text is replaced, and a line break in it is an Enter.
fn takes_one_line(element: &Element) -> bool {
    let state = |bit: u32| element.states >> bit & 1 == 1;
    state(STATE_SINGLE_LINE) && !state(STATE_MULTI_LINE)
}

/// What a field came to hold after something was typed into it.
struct ReadBack {
    /// `None` when it cannot be read.
    shown: Option<String>,
    holds: bool,
    /// The letters and digits are right, and a sign or an emoji of the text is not there: the app may
    /// have cut it or may write it its own way.
    but_signs: bool,
    /// Some of the text may still be on its way: typed again, it would be there twice.
    coming: bool,
}

/// Reads a field until it holds `text` or stands still. `None` when the user stopped the task.
async fn settled_text(
    shared: &Arc<Mutex<SharedState>>,
    element: &Element,
    text: &str,
    before: Option<&str>,
) -> Option<ReadBack> {
    let (client, halt) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), Arc::clone(&st.halt))
    };
    let task = task_gen(shared).await;
    let replace = takes_one_line(element);
    let most = TEXT_MOST + LETTER_MOST * u32::try_from(text.chars().count()).unwrap_or(u32::MAX / 1000);
    let started = Instant::now();
    let mut since = started;
    let mut last: Option<String> = None;
    let mut moved = false;
    loop {
        let shown = client.read_text(element).await;
        if halt.load(Ordering::Acquire) != task {
            return None;
        }
        let now = Instant::now();
        if shown != last {
            since = now;
        }
        moved |= shown.is_some() && shown.as_deref() != before;
        let letters = shown.as_deref().is_some_and(|s| holds_text(s, before, text, replace));
        let holds = letters && shown.as_deref().is_some_and(|s| holds_signs(s, before, text, replace));
        let coming = shown.as_deref().is_some_and(|s| is_start_of(s, before, text, replace) || !has_end_of(s, before, text));
        let quiet = match (moved, coming) {
            _ if shown.is_none() => TEXT_QUIET,
            (false, _) => TEXT_ARRIVES,
            (true, true) => TEXT_GROWS,
            (true, false) => TEXT_QUIET,
        };
        // What could not be read before is not worth waiting for.
        let never = shown.is_none() && before.is_none();
        if holds || never || now - since >= quiet || now - started >= most {
            let only_signs = !text.chars().any(char::is_alphanumeric) && !text.is_ascii();
            let but_signs = !holds && moved && (letters || only_signs);
            return Some(ReadBack { shown, holds, but_signs, coming: coming || !moved || now - since < quiet });
        }
        last = shown;
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// Whether a field that held `before` now holds what was typed, once.
///
/// Compares letters and digits: fields may reformat what is typed (phone masks, case), and the rest is
/// for [`holds_signs`]. In a replaced field the text must come first
/// ("awebcam" is wrong, "webcam pro" can be the app's own completion); only numbers may gain a prefix,
/// such as "R$" or "+55". Elsewhere it must be there once more than before.
fn holds_text(shown: &str, before: Option<&str>, wanted: &str, replaced: bool) -> bool {
    let plain = |s: &str| -> String {
        s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let (shown_plain, wanted_plain) = (plain(shown), plain(wanted));
    let (now, then, text) = if wanted_plain.is_empty() {
        (shown, before.map(str::to_string), wanted)
    } else {
        (shown_plain.as_str(), before.map(plain), wanted_plain.as_str())
    };
    if !replaced {
        // Without the text of before, one that was already there cannot be told from the new one.
        return then.is_some_and(|then| now.matches(text).count() == then.matches(text).count() + 1);
    }
    // The old text can begin with the new one: it says nothing until it changes.
    if then.as_deref() == Some(now) && now != text {
        return false;
    }
    let once = |rest: &str| !rest.contains(text);
    now.strip_prefix(text).is_some_and(once)
        || text.chars().all(|c| c.is_ascii_digit()) && now.strip_suffix(text).is_some_and(once)
}

/// Whether a field shows only the first part of what was typed.
fn is_start_of(shown: &str, before: Option<&str>, wanted: &str, replaced: bool) -> bool {
    let new = if replaced { Some(shown) } else { shown.strip_prefix(before.unwrap_or_default()) };
    new.is_some_and(|new| !new.is_empty() && new.len() < wanted.len() && wanted.starts_with(new))
}

/// Whether the last of what was typed is there, so that nothing more comes: keys arrive in their order. A
/// page may write the text its own way meanwhile. An end that is also somewhere before says nothing.
fn has_end_of(shown: &str, before: Option<&str>, wanted: &str) -> bool {
    const END: usize = 4;
    let plain = |s: &str| -> Vec<char> { s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let (mut now, mut then, mut text) = (plain(shown), plain(before.unwrap_or_default()), plain(wanted));
    if text.is_empty() {
        (now, then, text) = (shown.chars().collect(), before.unwrap_or_default().chars().collect(), wanted.chars().collect());
    }
    let count = |all: &[char], part: &[char]| all.windows(part.len().max(1)).filter(|at| *at == part).count();
    let end = &text[text.len().saturating_sub(END)..];
    let new = |part: &[char]| count(&now, part) > count(&then, part);
    // All of it, beside something else; or its end, where some of it got lost.
    new(&text) || text.len() > END && count(&text, end) == 1 && new(end)
}

/// Whether every sign of the text came too: Chrome and Electron can cut an emoji while the letters
/// around it are right. Spaces do not count, nor what a mask of numbers puts in or takes out.
fn holds_signs(shown: &str, before: Option<&str>, wanted: &str, replaced: bool) -> bool {
    const CUT: char = '\u{fffd}';
    let masked = wanted.chars().any(|c| c.is_ascii_digit());
    let count = |s: &str, sign: char| s.chars().filter(|c| *c == sign).count();
    let old = if replaced { "" } else { before.unwrap_or_default() };
    let signs = wanted.chars().filter(|c| !c.is_alphanumeric() && !c.is_whitespace() && !(masked && "-./(),$+:".contains(*c)));
    signs.into_iter().all(|c| count(shown, c) >= count(old, c) + count(wanted, c))
        && count(shown, CUT) <= count(old, CUT) + count(wanted, CUT)
}

fn typed_line(submit: bool, known: Typed) -> String {
    let done = if submit { "typed the text and pressed Enter" } else { "typed the text" };
    match known {
        Typed::Checked => done.into(),
        _ => format!("{done}, but it was not read back: check with dive_look"),
    }
}

/// The error when a field does not hold what was typed. What it shows is not repeated: it may be
/// what was typed, or a secret of its own, and the error goes to the model and the trace.
fn not_shown(field: &str, shown: &str) -> String {
    format!(
        "\"{field}\" does not show the requested text ({} characters there); Enter was not pressed",
        shown.chars().count()
    )
}

/// The error when the keyboard went elsewhere: the text was sent, and some of it may be there.
fn lost_focus(field: &str) -> String {
    format!("\"{field}\" lost the keyboard while the text was typed, so part of it may be elsewhere; Enter was not pressed")
}

// Refusals before anything is typed or pressed: the step may be tried again another way.

pub const NO_FIELD: &str = "no text field has the keyboard, so nothing was typed. Click the field first, or give the step the \
     `element` of the field";
pub const NO_FIELD_FOR_ENTER: &str = "no text field has the keyboard, so Enter was not pressed. Click the field first, or click \
     the button itself";
pub const FOCUS_UNKNOWN: &str = "the window did not say in time which field has the keyboard, so nothing was typed or pressed. \
     Look again and give the step its `element`";
pub const NO_TREE: &str = "this app does not say what has the keyboard, so nothing was typed or pressed. Tell the user that the \
     Dive cannot type here";
pub const CANNOT_CHECK: &str = "what is typed here cannot be read back, so it is not sent together with Enter and nothing was \
     typed. Type it without `submit`, look at it with dive_look, then press Enter in a batch of its own";
pub const ONE_FIELD_PER_STEP: &str = "a line break here is an Enter and a tab leaves the field, so nothing was typed. Use one step \
     for each field, and `submit` for Enter";
pub const NO_LINE_BREAK: &str = "a line break here runs the code of the cell, so nothing was typed. Type it one line at a time, or \
     tell the user to run it";
pub const TERMINAL_IN_PAGE: &str = "refused: this is a terminal inside a page, and the Dive neither clicks nor types in terminals";
/// The text is in the window and Enter was not pressed: typing it again would double it.
pub const CHECK_BEFORE_ENTER: &str = "the text was typed but not read back, so Enter was not pressed. Look at it with dive_look, then \
     press Enter in a batch of its own";
const STOPPED_TYPING: &str = "stopped before this step: the user spoke or took the controls back";

/// The address bar takes only addresses. The text is not repeated (R2-B7).
const ADDRESS_BAR_ONLY: &str = "the address bar only takes the address of a site, like mercadolivre.com.br, \
     and that text is not one. To search, use the search field of the site";

/// Where the keyboard is, as far as the app tells.
enum Keyboard {
    Field(Element),
    /// The app describes itself, and no text field has the focus.
    Elsewhere,
    /// The app has nothing to say about its window, now or ever: a game, a drawing.
    Untold,
    /// The app should know and did not answer.
    Unknown,
}

impl Keyboard {
    /// Why no key goes out when no text field has the keyboard. `elsewhere` when that is certain.
    fn why_not(&self, elsewhere: &'static str) -> &'static str {
        match self {
            Self::Field(_) | Self::Elsewhere => elsewhere,
            Self::Untold => NO_TREE,
            Self::Unknown => FOCUS_UNKNOWN,
        }
    }

    fn of(scene: &Scene) -> Self {
        // Notes of `SceneClient::build`.
        const NOTHING_TO_SAY: [&str; 3] =
            ["exposes no accessibility tree", "no application is exposing accessibility", "tree has no interactive elements"];
        if let Some(field) = scene.focused_field() {
            Self::Field(field.clone())
        } else if !scene.elements.is_empty() {
            Self::Elsewhere
        } else if scene.note.as_deref().is_some_and(|note| NOTHING_TO_SAY.iter().any(|n| note.contains(n))) {
            Self::Untold
        } else {
            Self::Unknown
        }
    }
}

/// The text field that has the keyboard, after giving a click or a key the time to move it.
async fn field_after_click(shared: &Arc<Mutex<SharedState>>) -> Keyboard {
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    loop {
        let wm = fresh_wm(shared).await;
        let keyboard = Keyboard::of(&*read_scene(shared, &wm).await);
        if matches!(keyboard, Keyboard::Field(_)) || Instant::now() >= deadline {
            return keyboard;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

/// The field that was clicked last, if it is one of the window in front. The same field of a window
/// that lost the focus may still say that it has it.
async fn clicked_field(shared: &Arc<Mutex<SharedState>>, clicked: Option<Aimed>) -> Option<Element> {
    let field = clicked?.element.filter(Element::is_editable)?;
    let client = { shared.lock().await.scene_client.clone() };
    let (listed, _) = client.lookup(field.id).await?;
    let wm = fresh_wm(shared).await;
    focused_window(&wm).is_some_and(|w| w.id == listed.window_id).then_some(field)
}

pub(crate) fn has_enter(keys: &[String]) -> bool {
    key_names(keys).is_some_and(|names| names.iter().any(|name| matches!(name.as_str(), "return" | "kp_enter")))
}

/// The keys of a combination, each by the one name it has in `keys`, in lower case, and a modifier the
/// same on both sides. `None` when one of them has no name there: it is not pressed.
pub(crate) fn key_names(keys: &[String]) -> Option<Vec<String>> {
    let one = |name: &'static str| match name {
        _ if keys::is_ctrl(name) => "ctrl".to_string(),
        _ if keys::is_shift(name) => "shift".to_string(),
        "ISO_Level3_Shift" => "altgr".to_string(),
        _ if keys::is_alt(name) => "alt".to_string(),
        _ if keys::is_super(name) => "super".to_string(),
        // a sign goes by itself, as a letter does
        _ => ('!'..='~').find(|sign| !sign.is_ascii_alphanumeric() && !"+-,.=".contains(*sign) && keys::canonical(&sign.to_string()) == Some(name)).map_or_else(|| name.to_lowercase(), String::from),
    };
    Some(keys::combo(keys)?.into_iter().map(one).collect())
}

/// The batch with each key by its one name: what was judged is what lume-comp gets.
pub(crate) fn with_key_names(ops: &[DiveInputOp]) -> Vec<DiveInputOp> {
    let named = |op: &DiveInputOp| match op {
        DiveInputOp::KeyCombo { keys } => keys::combo(keys).map(|names| DiveInputOp::KeyCombo { keys: names.into_iter().map(String::from).collect() }),
        _ => None,
    };
    ops.iter().map(|op| named(op).unwrap_or_else(|| op.clone())).collect()
}

tokio::task_local! {
    static MEANT: Meant;
}

/// What a step knows about the input it sends. Without it, [`gate`] finds out by itself.
#[derive(Debug, Clone, Default)]
struct Meant {
    /// What a click is for, as it was found a moment ago.
    target: Option<Element>,
    /// What the model calls it.
    said: String,
    /// The text field that keys are for.
    field: Option<Element>,
    /// The window that was in front when the step began. The field of one behind it can still say that
    /// it has the focus.
    window: Option<String>,
    /// The user said this very shortcut, and no model came between.
    by_user: bool,
    /// The pointer moved since anything was read, so nothing read before that counts any more.
    pointer_came: bool,
}

impl Meant {
    fn click(aimed: &Aimed, at: &Target) -> Self {
        let said = [&at.text, &at.name].into_iter().flatten().cloned().collect::<Vec<_>>().join(" ");
        Self { target: aimed.element.clone(), said, ..Self::default() }
    }

    fn keys_to(field: &Element, window: &Option<String>) -> Self {
        Self { field: Some(field.clone()), window: window.clone(), ..Self::default() }
    }
}

async fn meaning<F: Future>(meant: Meant, work: F) -> F::Output {
    MEANT.scope(meant, work).await
}

/// Runs the shortcut of a whole command the user said, such as "fecha a aba".
pub(crate) async fn said_by_user<F: Future>(work: F) -> F::Output {
    meaning(Meant { by_user: true, ..Meant::default() }, work).await
}

pub const NO_KEY_FOR_CONTROLS: &str = "refused: no text field has the keyboard, so this key could press a button or change \
     something. Click the field first, or click the control itself";
/// Final, as [`only_the_user`]: nobody knows what is selected.
pub const ACTS_ON_SELECTION: &str = "refused: outside a text field this key erases what is selected, so the Dive did not press it. \
     Tell the user that it is left for them";
pub const NOTHING_KNOWN_THERE: &str = "refused: no known element is at that point, so nothing was clicked. Look again and give the \
     step an `element`";
pub const TARGET_CHANGED: &str = "refused: the target changed or went away since the screen was read, so nothing was clicked. Look \
     again and choose from the new list";
pub const NOT_THIS_SHORTCUT: &str = "refused: the Dive does not press this shortcut. Click on the screen instead";
pub const ANOTHER_WINDOW: &str = "refused: another window came to the front during this step, so the keys were not sent there. Some of \
     the text may already be typed: look at both windows before you go on";
const FOCUS_MAY_MOVE: &str = "refused: a click or a key before it in the same batch may move the keyboard. Send it in a step of its own";

pub const OTHER: &str = "gets past something that guards the computer, or hides what it is";

/// What the user is told when something is theirs to do.
pub fn only_the_user(what: Verdict) -> Option<String> {
    let what = match what {
        Verdict::Free => return None,
        Verdict::Ask(Kind::Erase) => "erases something",
        Verdict::Ask(Kind::Send) => "sends something",
        Verdict::Ask(Kind::Buy) => "buys something",
        Verdict::Ask(Kind::Account) => "changes an account or a permission",
        Verdict::Ask(Kind::Close) => "closes something that may not be saved",
        Verdict::Ask(Kind::Other) => OTHER,
        Verdict::Never(what) => what,
    };
    Some(format!(
        "{ONLY_THE_USER} ({what}), so the Dive refused and did not press it. Do not try it another way: tell the user that it \
         was refused and is left for them"
    ))
}

/// How long what was read of a window still says what is not in it.
const SCENE_LASTS: Duration = Duration::from_millis(400);

/// How the refusals of [`only_the_user`] begin.
pub const ONLY_THE_USER: &str = "refused: this is for the user to press";

/// The one way out for clicks, text and keys, whoever sends them: a step, a shortcut without a model or
/// a raw batch of a client. Refuses the whole batch before anything of it is sent, unless
/// - text and editing keys go to a text field that has the keyboard right now,
/// - no other key goes to a button, a link, a menu or a box that has the focus,
/// - a click lands on something known, where the app describes itself,
/// - and nothing of it is the user's to press, see [`risk::judge`].
///
/// What the user can say yes to comes back as [`Seen::asks`], and `brake.rs` lets it out only with that
/// yes. `again` is a look after the user's click: it trusts nothing that was read before.
pub(crate) async fn gate(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp], again: bool) -> Result<Seen, String> {
    let meant = MEANT.try_with(Clone::clone).unwrap_or_default();
    // Taken before the look: a window that comes to the front during it does not count as looked at.
    let window = focused_window(&shared.lock().await.wm_state).map(|w| w.id.clone());
    // On the heap: what it keeps while it waits is large, and it stands at the bottom of every caller.
    let outcome = Box::pin(gated(shared, ops, &meant, again)).await;
    if let Err(why) = &outcome {
        trace::emit("input.refused", json!({ "why": why }));
    }
    outcome.map(|(asks, told)| Seen { window, moves: only_moves(ops), asks, told, looked: Instant::now() })
}

/// Whether a click at `point` hits `element` and nothing else. An app that does not say what is there is
/// read once more: when that does not come, or shows anything else at the point, the answer is no.
async fn still_there(shared: &Arc<Mutex<SharedState>>, wm: &WmState, client: &SceneClient, scene: &Scene, element: &Element, point: (f64, f64)) -> bool {
    let under = client.is_under(scene, wm, element, point).await;
    let there = match under {
        Under::It => true,
        Under::Other => false,
        Under::Untold => {
            let now = read_scene(shared, wm).await;
            let at = now.elements_at(point.0, point.1);
            now.window_id == scene.window_id && !at.is_empty() && at.iter().all(|e| e.obj == element.obj && e.name == element.name && e.role == element.role)
        }
    };
    trace::emit("aim.rechecked", json!({ "under": format!("{under:?}"), "there": there }));
    there
}

/// The look at something that comes later: refused now if it would be then.
async fn gate_ahead(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp]) -> Result<bool, String> {
    let asks = gate(shared, ops, false).await?.asks;
    if let Some(subject) = &asks {
        confirm::can_ask(shared, subject).await?;
    }
    Ok(asks.is_some())
}

/// The user is asked about one thing at a time, and what they said yes to is all that goes out.
const ONE_AT_A_TIME: &str = "refused: a step that erases, sends, buys, or that the Dive does not know goes in a batch of its own. \
     Nothing was done";

/// That a batch was looked at and may go out, to the window that was in front then. Only [`gate`]
/// makes one.
#[derive(Debug)]
pub(crate) struct Seen {
    window: Option<String>,
    moves: bool,
    /// What the user has to say yes to first.
    pub(crate) asks: Option<Subject>,
    /// Buttons that go out because the user named them, which counts once.
    pub(crate) told: Vec<String>,
    /// When the last look ended.
    pub(crate) looked: Instant,
}

impl Seen {
    /// Whether that window is still in front.
    pub(crate) fn holds(&self, wm: &WmState) -> Result<(), String> {
        if self.moves || focused_window(wm).map(|w| &w.id) == self.window.as_ref() { Ok(()) } else { Err(ANOTHER_WINDOW.into()) }
    }
}

/// How long the editor may take to show the title of the file that a press brought up, and the viewer that
/// of a picture.
const TITLE_COMES: Duration = Duration::from_millis(400);
/// How long Files may take to make a new folder and open the field of its name.
const FOLDER_COMES: Duration = Duration::from_millis(500);
const ONE_LEFT_PRESS: &str = "refused: one click in each step, with the left button once or twice or the right one once. The \
     middle button closes tabs and pastes";
const ONE_PRESS: &str = "refused: a double click is for a row, an icon or a text. This takes one press: click it with a count of 1";
const TOO_SOON: &str = "refused: a press so soon after the last one there would count as a double click";
/// Two presses that apps would take for a double click: they wait up to half a second for the second one.
const DOUBLE_CLICK: Duration = Duration::from_millis(600);
/// And a few pixels away.
const SAME_PLACE: f64 = 12.0;

/// The one rule for buttons of the mouse: a batch has at most one click, a single or a double one of the
/// left button or a single one of the right. The middle one pastes in a field and closes a tab.
pub(crate) fn presses_once(ops: &[DiveInputOp]) -> Result<(), String> {
    let mut presses = ops.iter().filter(|op| matches!(op, DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. }));
    match (presses.next(), presses.next()) {
        (None, _)
        | (Some(DiveInputOp::PointerClick { button: DiveMouseButton::Left, count: 1 | 2, .. } | DiveInputOp::PointerClick { button: DiveMouseButton::Right, count: 1, .. }), None) => Ok(()),
        _ => Err(ONE_LEFT_PRESS.into()),
    }
}

/// Where the batch presses, or ends with the pointer.
pub(crate) fn press_point(ops: &[DiveInputOp]) -> Option<(f64, f64)> {
    ops.iter().rev().find_map(|op| match op {
        DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. } | DiveInputOp::PointerMoveAbs { x, y } => Some((*x, *y)),
        _ => None,
    })
}

/// How long until a press there is one of its own, and not the second half of a double click.
async fn until_apart(shared: &Arc<Mutex<SharedState>>, point: Option<(f64, f64)>) -> Duration {
    let Some((at, last)) = shared.lock().await.last_press else { return Duration::ZERO };
    let apart = point.zip(last).is_some_and(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1) > SAME_PLACE);
    if apart { Duration::ZERO } else { DOUBLE_CLICK.saturating_sub(at.elapsed()) }
}

/// Whether nothing of a batch presses or types.
pub(crate) fn only_moves(ops: &[DiveInputOp]) -> bool {
    ops.iter().all(|op| matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. }))
}

/// What came of [`risk::judge`], when it is not refused.
#[derive(Debug, Clone, Copy, PartialEq)]
#[must_use = "what has to be asked is not free"]
enum Judged {
    Free,
    /// Free only because the user asked for it.
    Agreed,
    /// Only with the user's yes.
    Ask(Kind),
}

impl Judged {
    fn asks(self) -> Option<Kind> {
        if let Self::Ask(kind) = self { Some(kind) } else { None }
    }
}

/// `element` goes with whether it is part of a page, see [`SceneClient::in_page`].
fn decide(press: Press, element: Option<(&Element, bool)>, link: Link, around: &Around) -> Result<Judged, String> {
    let target = element.map(|(e, in_page)| risk::Target {
        opens: e.opens(),
        link,
        name: &e.name,
        role: e.role,
        editable: e.is_editable(),
        one_line: takes_one_line(e),
        in_page,
    });
    match risk::judge(press, target.as_ref(), around) {
        Verdict::Free if risk::is_agreed(press, target.as_ref(), around) => Ok(Judged::Agreed),
        Verdict::Free => Ok(Judged::Free),
        Verdict::Ask(kind) => Ok(Judged::Ask(kind)),
        never => Err(only_the_user(never).unwrap_or_default()),
    }
}

/// Whether some of a text would arrive as a key: Enter, Tab, Esc, or a line break by another name.
fn has_keys(text: &str) -> bool {
    text.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

/// Whether Shift+Enter only breaks a line there. A text that can be written in and does not say that it
/// takes one line, like the ones of web editors, takes many.
fn takes_many_lines(element: &Element) -> bool {
    !takes_one_line(element)
}

/// How a key is treated by where the keyboard is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    /// Goes on, back, or to another place, and presses nothing.
    Anywhere,
    /// A move of a game, or in a list. On a slider or a menu it changes something.
    NotOnControls,
    /// Writes or edits.
    InField,
    /// A new line in a field that has many.
    NewLine,
    Enter,
    Never,
}

fn use_of(keys: &[String], browser: bool, by_user: bool) -> Use {
    let Some(mut names) = key_names(keys) else { return Use::Never };
    names.sort_by_key(|k| !matches!(k.as_str(), "ctrl" | "alt" | "altgr" | "shift" | "super"));
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    match names.as_slice() {
        ["shift", "return"] => Use::NewLine,
        ["return" | "kp_enter"] => Use::Enter,
        ["tab" | "escape" | "page_up" | "page_down"]
        | ["shift", "tab"]
        | ["ctrl", "c" | "f"] => Use::Anywhere,
        ["ctrl", "t" | "r" | "l" | "n" | "tab" | "0" | "plus" | "minus" | "equal"]
        | ["ctrl", "shift", "tab" | "t"]
        | ["alt", "left" | "right"]
        | ["f5"]
            if browser || by_user =>
        {
            Use::Anywhere
        }
        ["ctrl", "w" | "z"] if by_user => Use::Anywhere,
        // A model that pastes may not know what; the user who says "cola" does.
        ["ctrl", "v"] if by_user => Use::InField,
        ["up" | "down" | "left" | "right" | "home" | "end"] => Use::NotOnControls,
        [one] if one.len() == 1 && one.as_bytes()[0].is_ascii_digit() => Use::NotOnControls,
        ["ctrl" | "shift", "left" | "right" | "up" | "down" | "home" | "end"]
        | ["ctrl", "shift", "left" | "right" | "home" | "end"]
        | ["ctrl", "a" | "x" | "z" | "y" | "b" | "i" | "u" | "backspace" | "delete"]
        | ["ctrl", "shift", "z"]
        | ["backspace" | "delete" | "space" | "plus" | "minus" | "comma" | "period"] => Use::InField,
        [one] | ["shift", one] if one.chars().count() == 1 => Use::InField,
        _ => Use::Never,
    }
}

/// Whether these are Ctrl and that letter.
fn has_letter(keys: &[String], letter: &str) -> bool {
    key_names(keys).is_some_and(|names| names.len() == 2 && names.iter().any(|k| k == "ctrl") && names.iter().any(|k| k == letter))
}

/// What the user is asked once in a request, before keys go where the Dive cannot see who gets them.
pub const BLIND: &str = "keys to a program that does not say what has the keyboard";

/// Refuses keys that would go to a terminal: to `field`, or to one that is too small to be listed.
/// `true` when nobody can tell, in a window where it could be one.
async fn may_be_terminal(client: &SceneClient, scene: &Scene, field: Option<&Element>) -> Result<bool, String> {
    let listed = async {
        match field {
            Some(field) if client.wait_focused(field, Duration::ZERO).await => Some(tokio::join!(client.terminal(field), client.in_page(field))),
            _ => None,
        }
    };
    let (listed, any) = tokio::join!(listed, client.terminal_in(scene, STATE_FOCUSED));
    match listed {
        Some((Terminal::Yes, _)) => Err(TERMINAL_IN_PAGE.into()),
        _ if any == Terminal::Yes => Err(TERMINAL_IN_PAGE.into()),
        Some((Terminal::Untold, in_page)) => Ok(in_page),
        None => Ok(any == Terminal::Untold && (is_browser(&scene.app_id) || scene.elements.iter().any(|e| e.page.is_some()))),
        _ => Ok(false),
    }
}

/// [`may_be_terminal`], and a yes to the keyboard of that window is over with the first sign of one.
async fn no_terminal(shared: &Arc<Mutex<SharedState>>, client: &SceneClient, scene: &Scene, field: Option<&Element>) -> Result<bool, String> {
    let found = may_be_terminal(client, scene, field).await;
    if found.is_err() {
        shared.lock().await.confirm.no_more_typing();
    }
    found
}

/// See [`crate::lumeos_apps::verdict`].
#[cfg(not(test))]
use crate::lumeos_apps::verdict as rule_of_app;

/// What the rule of an app says in a test, which has none of those apps.
#[cfg(test)]
static APP_RULE: std::sync::Mutex<Option<Verdict>> = std::sync::Mutex::new(None);
#[cfg(test)]
fn rule_of_app(front: &WmWindow, ops: &[DiveInputOp], asked: &str, said: &str, before: &crate::lumeos_apps::Typed) -> Option<Verdict> {
    let set = *APP_RULE.lock().unwrap();
    set.or_else(|| crate::lumeos_apps::verdict(front, ops, asked, said, before))
}

/// Waits for an app, and no longer than the task lasts.
async fn wait_unless_stopped(shared: &Arc<Mutex<SharedState>>, task: u64, long: Duration) -> Result<(), String> {
    let until = Instant::now() + long;
    loop {
        if shared.lock().await.halt.load(Ordering::Acquire) != task {
            return Err(STOPPED.into());
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        tokio::time::sleep(left.min(Duration::from_millis(10))).await;
    }
}

async fn gated(
    shared: &Arc<Mutex<SharedState>>,
    ops: &[DiveInputOp],
    meant: &Meant,
    again: bool,
) -> Result<(Option<Subject>, Vec<String>), String> {
    if only_moves(ops) {
        return Ok((None, Vec::new()));
    }
    presses_once(ops)?;
    let presses = ops.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. }));
    if presses && !until_apart(shared, press_point(ops)).await.is_zero() {
        return Err(TOO_SOON.into());
    }
    let task = task_gen(shared).await;
    let (config, asked) = {
        let st = shared.lock().await;
        // Nothing was looked at, so nothing may go out, not even if the Dive is on again by then.
        if !st.config.enabled {
            return Err(DIVE_OFF.into());
        }
        if st.halt.load(Ordering::Acquire) != task {
            return Err(STOPPED.into());
        }
        (st.config.clone(), st.asked.clone())
    };
    // The window of now: whether Ctrl+R reloads a page depends on it.
    let mut wm = fresh_wm(shared).await;
    // A press may bring another file to the front of the editor, and its title comes a moment later.
    let since = { shared.lock().await.last_press.map(|(at, _)| at.elapsed()) };
    if let Some(early) = since.and_then(|since| TITLE_COMES.checked_sub(since)).filter(|early| !early.is_zero())
        && focused_window(&wm).is_some_and(crate::lumeos_apps::is_editor)
    {
        wait_unless_stopped(shared, task, early).await?;
        wm = fresh_wm(shared).await;
    }
    let before = { shared.lock().await.typed_now(task) };
    // A key that brought another picture may still be on its way, and the title comes after it.
    if let Some(early) = before.since().and_then(|since| TITLE_COMES.checked_sub(since)).filter(|early| !early.is_zero())
        && focused_window(&wm).is_some_and(|front| crate::lumeos_apps::erases_a_picture(front, ops))
    {
        wait_unless_stopped(shared, task, early).await?;
        wm = fresh_wm(shared).await;
    }
    if before.waits_for_a_name() && ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { .. })) {
        wait_unless_stopped(shared, task, FOLDER_COMES).await?;
    }
    let app = focused_window(&wm).map(|w| w.app_id.clone()).unwrap_or_default();
    // The programs of LumeOS have rules of their own, for shortcuts and Tab as well.
    if let Some(front) = focused_window(&wm).filter(|_| input_target(&wm, &config, ops).is_ok())
        && let Some(found) = rule_of_app(front, ops, &asked, &meant.said, &before)
    {
        if meant.window.as_ref().is_some_and(|window| *window != front.id) {
            return Err(ANOTHER_WINDOW.into());
        }
        return match found {
            // A reason of its own is a whole sentence, and may ask the user for something.
            Verdict::Never(why) => {
                if why == crate::lumeos_apps::NAME_IT {
                    shared.lock().await.name_asked.ask(Instant::now());
                }
                Err(why.into())
            }
            Verdict::Ask(kind) => match crate::lumeos_apps::question(front, ops, &asked, &meant.said, &before) {
                Some(question) => Ok((Some(Subject::of_app(kind, front, question, ops)), Vec::new())),
                None => Err(only_the_user(found).unwrap_or_default()),
            },
            Verdict::Free => Ok((None, Vec::new())),
        };
    }
    let use_of = |keys: &[String]| use_of(keys, is_browser(&app), meant.by_user);
    let one = |key: &String| use_of(std::slice::from_ref(key));
    let idle = |op: &DiveInputOp| match op {
        DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => true,
        DiveInputOp::PointerButton { pressed, .. } => !pressed,
        DiveInputOp::KeySym { keysym, pressed } => !pressed || one(keysym) == Use::Anywhere,
        DiveInputOp::KeyCombo { keys } => use_of(keys) == Use::Anywhere,
        _ => false,
    };
    let has_key = ops.iter().any(|op| !matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } | DiveInputOp::PointerClick { .. }));
    if ops.iter().all(idle) {
        let closes = ops.iter().any(|op| matches!(op, DiveInputOp::KeyCombo { keys } if has_letter(keys, "w")));
        if closes && focused_window(&wm).is_some_and(|w| risk::is_unsaved(&w.title)) && !risk::lets_go(&asked) {
            let [DiveInputOp::KeyCombo { keys }] = ops else { return Err(ONE_AT_A_TIME.into()) };
            let front = focused_window(&wm).ok_or("refused: no window has the focus")?;
            input_target(&wm, &config, ops)?;
            let client = { shared.lock().await.scene_client.clone() };
            let scene = read_scene(shared, &wm).await;
            let at = Setting { keys: Some(keys), ..Setting::new(Kind::Close, front, &scene) };
            return Ok((Some(confirm::subject(&client, at).await?), Vec::new()));
        }
        // Nothing here needs a look, but Ctrl+C stops what runs in a terminal.
        let front = focused_window(&wm).filter(|_| has_key && input_target(&wm, &config, ops).is_ok());
        if let Some(front) = front {
            let client = { shared.lock().await.scene_client.clone() };
            let scene = match client.latest().await.filter(|s| s.window_id == front.id) {
                Some(scene) => scene,
                None => read_scene(shared, &wm).await,
            };
            // The user's own shortcut goes where they are. A program that is no browser and says nothing of
            // itself has no terminal in it: those are told by their process.
            let blind = no_terminal(shared, &client, &scene, scene.focused_field()).await?;
            if blind && !meant.by_user && (scene.describes_itself() || is_browser(&front.app_id)) {
                if let Some(asks) = confirm::blind(shared, &client, front, &scene).await {
                    return Ok((Some(asks), Vec::new()));
                }
            }
        }
        return Ok((None, Vec::new()));
    }

    let never = ops.iter().find_map(|op| match op {
        DiveInputOp::KeyCombo { keys } if use_of(keys) == Use::Never => Some(keys.as_slice()),
        DiveInputOp::KeySym { keysym, pressed: true } if one(keysym) == Use::Never => Some(std::slice::from_ref(keysym)),
        _ => None,
    });
    if let Some(keys) = never {
        if risk::erases(keys) {
            return Err(ACTS_ON_SELECTION.into());
        }
        match risk::judge(Press::Keys(keys), None, &Around::default()) {
            Verdict::Ask(Kind::Close) if ops.len() == 1 => {}
            other => return Err(only_the_user(other).unwrap_or_else(|| NOT_THIS_SHORTCUT.into())),
        }
    }

    // A window that is off limits is not even read.
    input_target(&wm, &config, ops)?;
    let client = { shared.lock().await.scene_client.clone() };
    let front = focused_window(&wm).ok_or("refused: no window has the focus")?;
    if meant.window.as_ref().is_some_and(|window| *window != front.id) {
        return Err(ANOTHER_WINDOW.into());
    }
    // An older one may not have the password field that came since.
    let fresh = shared.lock().await.scene_built_at.is_some_and(|at| at.elapsed() < SCENE_LASTS);
    let known = fresh && !meant.pointer_came && (meant.target.is_some() || meant.field.is_some());
    let scene = match client.latest().await.filter(|s| known && !again && s.window_id == front.id) {
        // The target was read a moment ago. The rest of the window only adds doubts.
        Some(scene) => scene,
        None => read_scene(shared, &wm).await,
    };
    let around = Around {
        app_id: &front.app_id,
        title: &front.title,
        asked: &asked,
        said: &meant.said,
        secrets: scene.elements.iter().any(|e| risk::is_secret(e.role, &e.name)),
        ..Around::default()
    };
    let keyboard = match &meant.field {
        // As it is now, and not as it was before the user was asked.
        Some(field) if again => match client.read_again(&scene, field).await {
            Some(now) if client.wait_focused(&now, Duration::ZERO).await => Keyboard::Field(now),
            _ => Keyboard::Elsewhere,
        },
        Some(field) if client.wait_focused(field, Duration::ZERO).await => Keyboard::Field(field.clone()),
        Some(_) => Keyboard::Elsewhere,
        None => Keyboard::of(&scene),
    };
    // What stands around a field tells what it is for: a "code" can be the one of a bank.
    let (text, field_in_page) = match &keyboard {
        Keyboard::Field(field) => {
            let (text, in_page) = tokio::join!(client.text_around(field), client.in_page(field));
            (text.unwrap_or_default(), in_page)
        }
        _ => Default::default(),
    };
    let near: Vec<&str> = text.near.iter().map(String::as_str).collect();
    let around = Around { near: &near, dialog: text.dialog, form: text.form, ..around };
    let control = scene.elements.iter().any(|e| e.states >> STATE_FOCUSED & 1 == 1 && !e.is_editable());

    let field = if let Keyboard::Field(field) = &keyboard { Some(field) } else { None };
    let hidden = matches!(keyboard, Keyboard::Untold | Keyboard::Unknown);
    let untold = has_key && no_terminal(shared, &client, &scene, field).await?;
    // Arrows and digits move a game, whose program says nothing of itself. A terminal is told by its process.
    let moves = ops.iter().all(|op| idle(op) || matches!(op, DiveInputOp::KeyCombo { keys } if use_of(keys) == Use::NotOnControls));
    let plain_app = matches!(keyboard, Keyboard::Untold) && !is_browser(&app);
    let blind = untold || has_key && hidden && !(plain_app && (moves || meant.by_user));
    if blind && let Some(asks) = confirm::blind(shared, &client, front, &scene).await {
        // Before anything else: what goes into a window like this is asked about once.
        return Ok((Some(asks), Vec::new()));
    }

    if let Some(keys) = never {
        let at = Setting { keys: Some(keys), ..Setting::new(Kind::Close, front, &scene) };
        return Ok((Some(confirm::subject(&client, at).await?), Vec::new()));
    }

    let mut asks: Option<Subject> = None;
    let mut pointer: Option<(f64, f64)> = None;
    // Whether an op before may have moved the keyboard.
    let mut moved = false;
    let mut spends = Vec::new();
    // Still what was judged, and still there. The last thing before it goes out.
    let same = async |element: &Element, point| match client.read_again(&scene, element).await {
        Some(now) if now.name == element.name && now.role == element.role => {
            let there = still_there(shared, &wm, &client, &scene, &now, point).await;
            if there { Ok(()) } else { Err(TARGET_CHANGED.to_string()) }
        }
        _ => Err(TARGET_CHANGED.to_string()),
    };
    for op in ops {
        let lets_go = matches!(
            op,
            DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerButton { pressed: false, .. } | DiveInputOp::KeySym { pressed: false, .. }
        );
        if asks.is_some() && !lets_go {
            return Err(ONE_AT_A_TIME.into());
        }
        let keys = match op {
            DiveInputOp::PointerMoveAbs { x, y } => {
                pointer = Some((*x, *y));
                continue;
            }
            DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { pressed: true, .. } => {
                if let DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. } = op {
                    pointer = Some((*x, *y));
                }
                let point = pointer.ok_or(NOTHING_KNOWN_THERE)?;
                let element = match meant.target.as_ref().filter(|_| !again) {
                    // It was found on a page that goes on by itself: what is pressed is what it is now.
                    Some(was) => match client.read_again(&scene, was).await {
                        // And where it was found is still it, not a box that opened over it.
                        Some(now) if now.name == was.name && now.role == was.role && client.is_under(&scene, &wm, &now, point).await != Under::Other => Some(now),
                        _ => return Err(TARGET_CHANGED.into()),
                    },
                    None => client.element_under(&scene, &wm, point).await,
                };
                let first = !std::mem::replace(&mut moved, true);
                let right = matches!(op, DiveInputOp::PointerClick { button: DiveMouseButton::Right, .. });
                let Some(element) = element else {
                    // A drawing, or a program that says nothing: what the model calls it is all there is.
                    if !right && let Some(kind) = decide(Press::Click, None, Link::Unknown, &around)?.asks() {
                        if !first {
                            return Err(ONE_AT_A_TIME.into());
                        }
                        asks = Some(confirm::subject(&client, Setting::new(kind, front, &scene)).await?.guessed(&meant.said, front));
                    }
                    continue;
                };
                // The second press of a button lands on whatever the first one brought up.
                if matches!(op, DiveInputOp::PointerClick { count: 2, .. }) && !element.is_editable() && !matches!(element.role, "item" | "icon" | "text") {
                    return Err(ONE_PRESS.into());
                }
                // A page can call anything a text box; only the state says that one can write in it.
                let (text, in_page, terminal, link) = tokio::join!(client.text_around(&element), client.in_page(&element), client.terminal(&element), async {
                    if element.role == "link" { client.link_of(&element).await } else { None }
                });
                let field = element.states >> STATE_EDITABLE & 1 == 1 || element.is_editable() && !in_page;
                if terminal == Terminal::Yes {
                    return Err(TERMINAL_IN_PAGE.into());
                }
                // It opens a menu, whose entries are judged when one is pressed.
                if right {
                    same(&element, point).await?;
                    continue;
                }
                let text = text.unwrap_or_default();
                let (near, inside): (Vec<&str>, Vec<&str>) =
                    (text.near.iter().map(String::as_str).collect(), text.inside.iter().map(String::as_str).collect());
                let link = match &link {
                    Some((address, same_site)) => Link::To { address, same_site: *same_site },
                    None => Link::Unknown,
                };
                if field {
                    let around = Around { near: &near, dialog: text.dialog, form: text.form, inside: &inside, ..around };
                    if let Some(kind) = decide(Press::Click, Some((&element, in_page)), Link::Unknown, &around)?.asks() {
                        if !first {
                            return Err(ONE_AT_A_TIME.into());
                        }
                        let at = Setting { element: Some(&element), near: text.near.clone(), ..Setting::new(kind, front, &scene) };
                        asks = Some(confirm::subject(&client, at).await?);
                    }
                    same(&element, point).await?;
                    continue;
                }
                let name = risk::plain(&element.name);
                let twins = scene.elements.iter().filter(|e| !e.offscreen && !e.is_editable() && risk::plain(&e.name) == name).count();
                let around = Around { near: &near, dialog: text.dialog, form: text.form, menu: text.menu, inside: &inside, twins, ..around };
                let spent = shared.lock().await.turn_guard.told.contains(&name);
                let judged = decide(Press::Click, Some((&element, in_page)), link, &Around { spent, ..around })?;
                if judged == Judged::Agreed {
                    spends.push(name);
                }
                if let Some(kind) = judged.asks() {
                    if !first {
                        // What the click before does to the screen is not known yet.
                        return Err(ONE_AT_A_TIME.into());
                    }
                    let near = text.near.clone();
                    let at = Setting { element: Some(&element), near, alike: twins > 1, ..Setting::new(kind, front, &scene) };
                    asks = Some(confirm::subject(&client, at).await?);
                }
                same(&element, point).await?;
                continue;
            }
            DiveInputOp::TypeText { text } => {
                if has_keys(text) {
                    return Err(ONE_FIELD_PER_STEP.into());
                }
                if moved {
                    return Err(FOCUS_MAY_MOVE.into());
                }
                let field = match &keyboard {
                    Keyboard::Field(field) => field,
                    // Asked about above.
                    Keyboard::Untold | Keyboard::Unknown => continue,
                    Keyboard::Elsewhere => return Err(NO_FIELD.into()),
                };
                if let Some(kind) = decide(Press::Type, Some((field, field_in_page)), Link::Unknown, &around)?.asks() {
                    let at = Setting { element: Some(field), ..Setting::new(kind, front, &scene) };
                    asks = Some(confirm::subject(&client, at).await?.writes(text));
                }
                continue;
            }
            DiveInputOp::KeySym { keysym, pressed: true } => std::slice::from_ref(keysym),
            DiveInputOp::KeyCombo { keys } => keys.as_slice(),
            _ => continue,
        };
        let way = use_of(keys);
        if way == Use::Anywhere {
            moved = true;
            continue;
        }
        let field = if let Keyboard::Field(field) = &keyboard { Some(field) } else { None };
        if field.is_none() && risk::erases(keys) {
            return Err(ACTS_ON_SELECTION.into());
        }
        let mut asked_for = None;
        // What it would do comes first: that is the reason the user must hear.
        if way != Use::NewLine && (way != Use::Enter || field.is_some()) {
            // To paste is to type what is in the clipboard.
            let press = if has_letter(keys, "v") { Press::Type } else { Press::Keys(keys) };
            if field.is_some() || !matches!(press, Press::Type) {
                asked_for = decide(press, field.map(|field| (field, field_in_page)), Link::Unknown, &around)?.asks();
            }
        }
        if moved {
            return Err(FOCUS_MAY_MOVE.into());
        }
        match (way, field) {
            (Use::NewLine, Some(field)) if !takes_many_lines(field) => return Err(ONE_FIELD_PER_STEP.into()),
            // In a page Shift+Enter can send, and in a terminal it runs the line. No page says which.
            // In a cell of a notebook it runs the cell.
            (Use::NewLine, Some(field)) if field_in_page && client.runs_code(field).await => return Err(NO_LINE_BREAK.into()),
            (_, Some(_)) => {}
            (Use::NotOnControls, None) if !control => {}
            // A yes to the keys is none to what an Enter sends.
            (Use::Enter, None) => return Err(keyboard.why_not(NO_FIELD_FOR_ENTER).into()),
            // Asked about above, or the user's own keys where they are.
            (_, None) if hidden && (blind || meant.by_user && plain_app) => {}
            (_, None) => return Err(keyboard.why_not(NO_KEY_FOR_CONTROLS).into()),
        }
        if let Some(kind) = asked_for {
            if ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { .. })) {
                // What would be sent is not in the field yet, so nobody could be shown it.
                return Err(ONE_AT_A_TIME.into());
            }
            let at = Setting { element: field, keys: Some(keys), ..Setting::new(kind, front, &scene) };
            asks = Some(confirm::subject(&client, at).await?);
        }
        moved |= way == Use::Enter;
    }
    Ok((asks, spends))
}

/// Runs the steps in order and stops at the first failure.
pub async fn run_steps(
    shared: &Arc<Mutex<SharedState>>,
    raw: &[Value],
    reason: Option<String>,
    space: Option<&str>,
    actor: Actor,
) -> Report {
    // Under the generation it starts with (or its turn's): a stop from now on refuses its input.
    let turn = { shared.lock().await.turns };
    let report = as_task(shared, Box::pin(steps_now(shared, raw, reason, space, actor))).await;
    let mut st = shared.lock().await;
    if st.status.phase == DivePhase::Acting && st.turns == turn {
        // A refused or finished batch leaves nothing acting.
        st.status.phase = DivePhase::Idle;
        st.broadcast_status();
    }
    report
}

async fn steps_now(
    shared: &Arc<Mutex<SharedState>>,
    raw: &[Value],
    reason: Option<String>,
    space: Option<&str>,
    actor: Actor,
) -> Report {
    let most = if actor == Actor::Agent { MAX_AGENT_STEPS } else { MAX_STEPS };
    if raw.is_empty() || raw.len() > most {
        return Report::fail(format!("ops must have 1 to {most} steps"));
    }
    let steps: Vec<Step> = match raw.iter().map(parse_step).collect() {
        Ok(steps) => join_scrolls(steps),
        Err(err) => return Report::fail(err),
    };
    // The apps of LumeOS show no field to click instead, so a few shortcuts of theirs are let through to
    // the gate, which judges them by the rules of the app.
    let wm = if actor == Actor::Voice { fresh_wm(shared).await } else { WmState::default() };
    let known = |keys: &[String]| focused_window(&wm).is_some_and(|front| crate::lumeos_apps::knows_shortcut(front, keys));
    if actor == Actor::Voice
        && let Some(err) = steps.iter().find_map(|step| match step {
            Step::Keys { keys } if !known(keys) => shortcut(keys),
            _ => None,
        })
    {
        trace::emit("guard.refused", json!({ "intent": [], "error": err }));
        return Report::fail(err);
    }
    let halted_before = task_gen(shared).await;
    {
        let wm = fresh_wm(shared).await;
        let mut st = shared.lock().await;
        if !st.config.enabled {
            return Report::fail(DIVE_OFF);
        }
        if st.mode() != DiveMode::Act {
            return Report::fail("Guide mode is on: switch the HUD to Act mode to allow control");
        }
        if let Some(win) = focused_window(&wm)
            && is_window_blocked(&win.app_id, &win.title, &st.config)
        {
            return Report::fail(format!("'{}' is on the sensitive-app blocklist", win.app_id));
        }
        if st.halt.load(Ordering::Acquire) != halted_before {
            return Report::fail(STOPPED);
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
        if let Err(err) = st.guard(actor).admit(&intent, before.signature()) {
            trace::emit("guard.refused", json!({ "intent": intent, "error": err }));
            return Report { scene: Some(before), ..Report::fail(err) };
        }
    }

    let mut report = Report::default();
    let mut last_click: Option<Aimed> = None;
    let mut now = Arc::clone(&before);
    let mut expect = Expect::Little;
    for (i, step) in steps.iter().enumerate() {
        // The user talked: what they say now decides the next step.
        // The first step too: a stop can come while the screen is read.
        if shared.lock().await.halt.load(Ordering::Acquire) != halted_before {
            report.error = Some("stopped before this step: the user took the controls back".into());
            trace::emit("action.halted", json!({ "done": report.done.len(), "left": steps.len() - i }));
            break;
        }
        match Box::pin(run_step(shared, step, reason.as_deref(), space, actor, &mut last_click, &mut report.typed)).await {
            Ok(line) => report.done.push(line),
            Err(err) => {
                report.error = Some(err);
                break;
            }
        }
        expect = expectation(step, last_click.as_ref());
        // The next target may be on the page that this click opens.
        if changes_page(step) && steps.get(i + 1).is_some_and(looks_for_something) {
            now = settle(shared, &now, expect).await;
        }
    }
    let cache = { shared.lock().await.screen_cache.clone() };
    cache.invalidate().await;

    // After a stop nobody waits for the screen: the user is told at once.
    let stopped = shared.lock().await.halt.load(Ordering::Acquire) != halted_before;
    let after = if stopped { now } else { settle(shared, &now, expect).await };
    trace::emit("scene.built", scene_event(&after, "after_action"));
    let mut changed = after.change_since(&before);
    if expect == Expect::Page && report.ok() && after.content() == before.content() {
        changed = "NOTHING happened after Enter, so the search or form was probably not sent".into();
    }
    trace::emit("action.effect", json!({ "intent": intent, "changed": changed, "title": after.title }));
    let mut st = shared.lock().await;
    if actor == Actor::Voice {
        st.before_action = Some((before, Instant::now()));
    }
    st.guard(actor).record(LastBatch {
        intent,
        screen: after.signature(),
        error: report.error.clone(),
    });
    drop(st);
    report.changed = Some(changed);
    report.scene = Some(after);
    report
}

/// Whether a click landed on the address bar of a browser: a field of the window, not of the page.
async fn in_address_bar(shared: &Arc<Mutex<SharedState>>, aimed: &Aimed) -> bool {
    let app = { focused_window(&shared.lock().await.wm_state).map(|w| w.app_id.clone()).unwrap_or_default() };
    let client = { shared.lock().await.scene_client.clone() };
    match aimed.element.as_ref().filter(|e| is_browser(&app) && e.is_editable()) {
        Some(field) => !client.in_page(field).await,
        None => false,
    }
}

fn expectation(step: &Step, clicked: Option<&Aimed>) -> Expect {
    match step {
        Step::Type { submit: true, .. } => Expect::Page,
        Step::Click { .. }
            if clicked.and_then(|a| a.element.as_ref()).is_some_and(|e| e.role == "link") =>
        {
            Expect::Link
        }
        _ => Expect::Little,
    }
}

fn changes_page(step: &Step) -> bool {
    matches!(step, Step::Click { .. } | Step::Type { submit: true, .. })
}

/// Whether a step has to find its target on the page, as opposed to a fixed point or a key.
fn looks_for_something(step: &Step) -> bool {
    match step {
        Step::Click { at, .. } | Step::Hover { at } | Step::Scroll { at, .. } | Step::Type { at, .. } => {
            at.element.is_some() || at.text.is_some()
        }
        Step::Keys { .. } => false,
    }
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
        Step::Scroll { at, reach, pace } => format!("scroll {reach:?} {pace:?} {}", name(at).await),
        Step::Type { at, text, submit } => {
            // The same text in one line is another try.
            let lines = if text.contains('\n') { " in lines" } else { "" };
            format!("type submit={submit}{lines} {}", name(at).await)
        }
        Step::Keys { keys } => format!("keys {}", keys.join("+")),
    }
}

async fn run_step(
    shared: &Arc<Mutex<SharedState>>,
    step: &Step,
    reason: Option<&str>,
    space: Option<&str>,
    actor: Actor,
    last_click: &mut Option<Aimed>,
    typed: &mut Vec<Typed>,
) -> Result<String, String> {
    let name_of = |aimed: &Aimed, at: &Target| {
        aimed.element.as_ref().map_or_else(|| at.label(), |e| e.name.clone())
    };
    let window = match step {
        Step::Type { .. } | Step::Keys { .. } => focused_window(&fresh_wm(shared).await).map(|w| w.id.clone()),
        _ => None,
    };
    match step {
        Step::Click { at, button, count } => {
            let aimed = resolve(shared, at, space).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), true).await;
            meaning(Meant::click(&aimed, at), press(shared, &aimed, *button, *count)).await?;
            *last_click = Some(aimed);
            Ok(format!("clicked \"{name}\""))
        }
        Step::Hover { at } => {
            let aimed = resolve(shared, at, space).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), false).await;
            let (x, y) = aimed.point;
            send(shared, &[DiveInputOp::PointerMoveAbs { x, y }]).await?;
            Ok(format!("pointed at \"{name}\""))
        }
        Step::Scroll { at, reach, pace } => {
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
            glide::scroll(shared, (x, y), *reach, *pace).await
        }
        Step::Type { at, text, submit } => {
            if !at.is_empty() {
                let aimed = resolve(shared, at, space).await?;
                if actor == Actor::Voice && !is_address(text) && in_address_bar(shared, &aimed).await {
                    return Err(ADDRESS_BAR_ONLY.into());
                }
                show_cursor(shared, aimed.point, reason.unwrap_or("Typing"), true).await;
                meaning(Meant::click(&aimed, at), press(shared, &aimed, DiveMouseButton::Left, 1)).await?;
                *last_click = Some(aimed);
            }
            let enter = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
            // Good for one text: after it, the page may have gone on to the next field.
            let field = match clicked_field(shared, last_click.take()).await {
                Some(field) => Keyboard::Field(field),
                None => field_after_click(shared).await,
            };
            let refused = match field {
                Keyboard::Untold | Keyboard::Unknown if !text.split('\n').any(has_keys) => {
                    let known = typed_blind(shared, text, *submit, &window, typed).await?;
                    return Ok(typed_line(*submit, known));
                }
                Keyboard::Field(element) => {
                    ensure_focus(shared, &element).await?;
                    let work = async {
                        // Before anything is typed or erased: a refusal leaves nothing half done.
                        gate_ahead(shared, &[DiveInputOp::TypeText { text: String::new() }]).await?;
                        if *submit {
                            gate_ahead(shared, std::slice::from_ref(&enter)).await?;
                        }
                        let known = type_into(shared, &element, text, *submit, typed).await?;
                        if *submit {
                            send(shared, std::slice::from_ref(&enter)).await?;
                        }
                        Ok(typed_line(*submit, known))
                    };
                    return meaning(Meant::keys_to(&element, &window), work).await;
                }
                other => other.why_not(NO_FIELD),
            };
            trace::emit("focus.checked", json!({ "element": null, "focused": false, "error": refused }));
            Err(refused.into())
        }
        Step::Keys { keys } => {
            let mut meant = Meant { window: window.clone(), ..Meant::default() };
            if has_enter(keys) {
                meant = match field_after_click(shared).await {
                    // In a batch of its own, the model has seen the text.
                    Keyboard::Field(_) if typed.last().is_some_and(|t| *t != Typed::Checked) => {
                        return Err(CHECK_BEFORE_ENTER.into());
                    }
                    Keyboard::Field(field) => Meant::keys_to(&field, &window),
                    // An app of LumeOS shows no field, and the gate has its rules for Enter.
                    Keyboard::Untold if focused_window(&fresh_wm(shared).await).is_some_and(crate::lumeos_apps::is_one) => meant,
                    other => return Err(other.why_not(NO_FIELD_FOR_ENTER).into()),
                };
            }
            // Tab, Enter, Escape, an arrow, a shortcut: any key may take the keyboard elsewhere.
            *last_click = None;
            let task = task_gen(shared).await;
            let folder = if has_enter(keys) { crate::named::NewFolder::of(shared, task).await } else { None };
            if let Some(why) = folder.as_ref().and_then(crate::named::NewFolder::is_taken) {
                return Err(why);
            }
            meaning(meant, send(shared, &[DiveInputOp::KeyCombo { keys: keys.clone() }])).await?;
            let made = match &folder {
                Some(folder) => format!(". {}", folder.confirm(shared, task).await),
                None => String::new(),
            };
            Ok(format!("pressed {}{made}", keys.join("+")))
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
    fn errors_never_repeat_what_was_typed() {
        // R2-B7: they go to the model and to the trace
        let err = not_shown("Senha", "hunter2-and-more");
        assert!(!err.contains("hunter2") && err.contains("16 characters"), "{err}");
        assert!(!ADDRESS_BAR_ONLY.contains('{'));
    }

    #[test]
    fn no_step_carries_nan_or_infinity() {
        for bad in ["NaN", "inf", "-inf", "infinity"] {
            let click = parse_step(&json!({"type":"click","x":bad,"y":"10"}));
            assert!(click.is_err(), "{bad}: {click:?}");
            let scroll = parse_step(&json!({"type":"scroll","dy":bad}));
            assert!(scroll.is_err(), "{bad}: {scroll:?}");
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
        let scroll = vec!["scroll By { dx: 0.0, dy: 600.0 } Normal ".to_string()];
        guard.last = Some(LastBatch { intent: scroll.clone(), screen: 2, error: None });
        assert!(guard.admit(&scroll, 2).is_ok());
        // "Next page" pressed again after the page really changed is legitimate.
        assert!(guard.admit(&click, 3).is_ok());
        assert!(guard.admit(&["keys Return".to_string()], 2).is_ok());
    }

    #[test]
    fn guard_gives_up_after_failures_on_different_targets() {
        let mut guard = TurnGuard::default();
        let failed = |i: usize, error: Option<&str>| LastBatch {
            intent: vec![format!("click {i}")],
            screen: 7,
            error: error.map(String::from),
        };
        for i in 0..MAX_FAILURES {
            assert!(guard.admit(&[format!("click {i}")], 7).is_ok());
            guard.record(failed(i, Some("covered by a dialog")));
        }
        let refusal = guard.admit(&["click something else".to_string()], 7).unwrap_err();
        assert!(refusal.contains("stopped") && refusal.contains("covered by a dialog"));
        // One success in between means it is getting somewhere.
        guard.record(failed(9, None));
        assert!(guard.admit(&["click something else".to_string()], 7).is_ok());
    }

    #[test]
    fn many_small_scrolls_become_one() {
        let scroll = |dy: f64| json!({"type": "scroll", "dy": dy});
        let parse = |raw: &[Value]| join_scrolls(raw.iter().map(|r| parse_step(r).unwrap()).collect());
        let joined = parse(&vec![scroll(300.0); 10]);
        assert_eq!(joined.len(), 1);
        assert!(matches!(joined[0], Step::Scroll { reach: Reach::By { dy, .. }, .. } if dy == 3000.0));
        assert_eq!(parse(&[scroll(300.0), scroll(-300.0)]).len(), 2);
        assert_eq!(parse(&[scroll(300.0), json!({"type": "key_combo", "keys": ["Tab"]}), scroll(300.0)]).len(), 3);
    }

    #[test]
    fn scroll_understands_distance_ends_and_pace() {
        let slow = parse_step(&json!({"type": "scroll", "to": "end", "speed": "slow"})).unwrap();
        assert!(matches!(slow, Step::Scroll { reach: Reach::End, pace: Pace::Slow, .. }));
        let down = parse_step(&json!({"type": "scroll", "dy": "400"})).unwrap();
        assert!(matches!(down, Step::Scroll { reach: Reach::By { .. }, pace: Pace::Normal, .. }));
        assert!(parse_step(&json!({"type": "scroll"})).unwrap_err().contains("dy"));
        assert!(parse_step(&json!({"type": "scroll", "to": "moon"})).unwrap_err().contains("moon"));
    }

    #[test]
    fn takes_no_picture_under_a_password_manager() {
        let window = |app: &str, x: i32, workspace: i32, minimized: bool| WmWindow {
            app_id: app.into(),
            title: app.into(),
            workspace_id: workspace,
            x,
            width: 500,
            height: 500,
            minimized,
            ..WmWindow::default()
        };
        let config = DiveConfig::default();
        let page = window("firefox", 0, 1, false);
        let covered = |other: WmWindow| {
            let wm = WmState { windows: vec![page.clone(), other], ..WmState::default() };
            covers_private(&wm, &page, &config)
        };
        assert!(covered(window("1password", 400, 1, false)));
        assert!(!covered(window("1password", 500, 1, false)));
        assert!(!covered(window("1password", 400, 2, false)));
        assert!(!covered(window("1password", 400, 1, true)));
        assert!(!covered(window("kitty", 400, 1, false)));
    }

    #[test]
    fn a_whole_game_fits_in_one_request() {
        let (mut voice, mut agent) = (TurnGuard::default(), TurnGuard::for_agent());
        let admitted = |guard: &mut TurnGuard| {
            (0..200).take_while(|i| guard.admit(&[format!("click {i}")], *i as u64).is_ok()).count()
        };
        // A 9x9 sudoku leaves about 50 cells to fill, one batch each.
        assert!(admitted(&mut voice) >= 60);
        assert!(admitted(&mut agent) >= 100);
    }

    #[test]
    fn the_voice_presses_one_key_and_no_shortcut() {
        let keys = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(shortcut(&keys(&["7"])), None);
        assert_eq!(shortcut(&keys(&["Return"])), None);
        assert_eq!(shortcut(&keys(&["+"])), None);
        assert!(shortcut(&keys(&["ctrl", "t"])).is_some());
        assert!(shortcut(&keys(&["ctrl+l"])).is_some());
        assert!(shortcut(&keys(&["Shift"])).is_some());
        let Step::Keys { keys } = parse_step(&json!({"type": "key", "key": "7"})).unwrap() else { panic!() };
        assert_eq!(keys, ["7"]);
    }

    #[test]
    fn the_address_bar_takes_addresses_and_not_searches() {
        for ok in ["mercadolivre.com.br", "https://github.com/castor639/airglide", "localhost:8080", "file:///tmp/a.html"] {
            assert!(is_address(ok), "{ok}");
        }
        for no in ["sudo", "webcam full hd", "mercadolivre.com.br/busca?q=webcam", "google.com/search?q=x", ""] {
            assert!(!is_address(no), "{no}");
        }
        assert!(is_browser("org.mozilla.firefox") && is_browser("google-chrome") && !is_browser("lume-term"));
    }

    #[test]
    fn a_cell_of_a_grid_is_part_of_the_target() {
        let Step::Click { at, .. } = parse_step(&json!({"type": "click", "element": 100002, "row": 2, "col": "3"})).unwrap()
        else {
            panic!()
        };
        assert_eq!((at.element, at.cell), (Some(100002), Some((2, 3))));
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
        let holds = |shown, wanted, replaced| holds_text(shown, Some(""), wanted, replaced);
        assert!(holds("webcam", "webcam", true));
        assert!(holds("webcam full hd", "webcam", true));
        assert!(holds("+55 (11) 98888-7777", "11988887777", true));
        assert!(holds("Câmera HD", "câmera hd", true));
        assert!(holds("old line\nnew line", "new line", false));
        // Traced live: a lost Ctrl turned select-all into a typed "a".
        assert!(!holds("awebcam", "webcam", true));
        assert!(!holds("webca", "webcam", true));
        assert!(!holds("", "webcam", true));
        assert!(!holds("ok", "!?", true));
    }

    #[test]
    fn typing_can_carry_its_own_target_and_submit() {
        let raw = json!({"type":"type_text","element":1007,"text":"webcam","submit":true});
        let Step::Type { at, text, submit } = parse_step(&raw).unwrap() else { panic!() };
        assert_eq!((at.element, text.as_str(), submit), (Some(1007), "webcam", true));
    }

    #[test]
    fn read_back_wants_the_text_once_and_with_its_signs() {
        assert!(!holds_text("webcamwebcam", Some(""), "webcam", true));
        assert!(!holds_text("5555", Some(""), "55", true));
        // Old text that begins with the new one is still the old text.
        assert!(!holds_text("webcam", Some("webcam"), "web", true));
        assert!(holds_text("webcam", Some("webcam"), "webcam", true));
        // Added to what was there: one more, not the one that was there, not two.
        assert!(!holds_text("oi", Some("oi"), "oi", false));
        assert!(holds_text("oi oi", Some("oi"), "oi", false));
        assert!(!holds_text("oi oioi", Some("oi"), "oi", false));
        assert!(!holds_text("oi", None, "oi", false));
    }

    #[test]
    fn a_lost_sign_is_noticed_and_a_mask_is_not_one() {
        let holds = |shown, wanted| holds_signs(shown, Some(""), wanted, true);
        assert!(holds("olá 🙂", "olá 🙂") && holds("👨‍👩‍👧", "👨‍👩‍👧"));
        // Cut in half, gone, one of two, and a family without the parts that join it.
        for (shown, wanted) in [("olá \u{fffd}", "olá 🙂"), ("olá", "olá 🙂"), ("🙂", "🙂🙂"), ("👨👩👧", "👨‍👩‍👧"), ("ana.com", "@ana.com")] {
            assert!(!holds(shown, wanted), "{shown} {wanted}");
        }
        assert!(holds("(98) 3221-0045", "98 3221 0045") && holds("9832210045", "(98) 3221-0045"));
        assert!(holds("1.234,50", "R$ 1234,50") && holds("webcam pro", "webcam"));
        // One that was there before is not the new one.
        assert!(!holds_signs("🙂 oi", Some("🙂 "), "oi 🙂", false));
        assert!(holds_signs("🙂 oi 🙂", Some("🙂 "), "oi 🙂", false));
    }

    #[test]
    fn enter_is_known_by_all_its_names() {
        for keys in [&["Return"][..], &["enter"], &["ctrl", "Return"], &["ctrl+KP_Enter"]] {
            assert!(has_enter(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>()), "{keys:?}");
        }
        assert!(!has_enter(&["Tab".into()]) && !has_enter(&["e".into()]));
    }

    /// Typing against a compositor and an accessibility tree that are both made up here and share one
    /// window, so a key lands where the focus really is.
    ///
    /// Each test runs in a process of its own, with folders of its own and no session bus: the desktop
    /// of whoever runs the tests is neither read nor typed into.
    mod desk {
        use std::collections::VecDeque;
        use std::os::fd::OwnedFd;
        use std::path::{Path, PathBuf};
        use std::pin::Pin;
        use std::sync::Mutex as Shut;

        use lume_wm::lume_comp::LumeCompBackend;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;
        use tokio::net::unix::OwnedReadHalf;
        use zbus::connection::socket::ReadHalf;
        use zbus::zvariant::{OwnedObjectPath, Value as Variant};

        use super::*;

        /// It does not answer what it is.
        const SILENT: &[(&str, &str)] = &[("", "")];
        const FAKE_BUS: &str = "LUME_DIVE_TEST_DESK";
        const BUTTON: u32 = 43;
        const LINK: u32 = 88;
        const MENU_ITEM: u32 = 35;
        const CHECKBOX: u32 = 7;
        const PARAGRAPH: u32 = 73;
        const CANVAS: u32 = 6;
        const ENTRY: u32 = 79;
        const PASSWORD: u32 = 40;

        #[derive(Clone)]
        struct Widget {
            name: &'static str,
            role: u32,
            one_line: bool,
            text: String,
            /// Whether the app lets anyone read the text.
            readable: bool,
            reads: usize,
            /// What the page says of it: its tag, its classes.
            about: &'static [(&'static str, &'static str)],
        }

        impl Widget {
            fn is_field(&self) -> bool {
                matches!(self.role, ENTRY | PASSWORD)
            }
        }

        fn widget(name: &'static str, role: u32, text: &str) -> Widget {
            Widget { name, role, one_line: true, text: text.into(), readable: true, reads: 0, about: &[] }
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Tree {
            Full,
            /// The app is not on the accessibility bus.
            None,
            /// It is there, and its window does not answer.
            Mute,
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Points {
            Told,
            /// It answers with an error.
            Refused,
            /// It never answers.
            Mute,
        }

        /// What the page answers when it is asked where it is.
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Address {
            /// Nobody above the page answers either.
            Untold,
            Told(&'static str),
            Refused,
            /// It never answers that.
            Silent,
        }

        struct Desk {
            tree: Tree,
            address: Address,
            widgets: Vec<Widget>,
            focus: Option<usize>,
            selected: bool,
            /// Keys on their way to the page, one each `pace`.
            queue: VecDeque<String>,
            pace: Duration,
            /// The page's own code, after every key.
            reacts: fn(&mut Desk),
            /// The page's own code, when the pointer comes.
            hovered: fn(&mut Desk),
            /// Why the compositor turns a text down.
            refuses: Option<&'static str>,
            /// How many times Ctrl gets lost, which makes an "a" of select-all.
            loses_ctrl: usize,
            front: &'static str,
            title: &'static str,
            /// What the app says of the element at a point.
            points: Points,
            /// Everything is in a menu that floats over the window.
            floats: bool,
            /// Everything is in a page.
            paged: bool,
            /// The app lists what is in that page as if it were of the window, some frames down.
            crossed: bool,
            /// What the box around every widget says of itself, when there is one.
            wrap: Option<&'static [(&'static str, &'static str)]>,
            /// The app does not answer which pages it has.
            hides_pages: bool,
            /// How wide the widgets are.
            width: i32,
            app: &'static str,
            /// Fields that the app only finds when it is asked who has the keyboard: too small to list.
            unlisted: Option<usize>,
            /// Where each widget stands, when not in its own row.
            rows: Vec<usize>,
            /// What was pressed or sent with the keyboard.
            acted: Vec<String>,
            sent: Vec<Value>,
        }

        impl Desk {
            fn new(focus: Option<usize>, widgets: Vec<Widget>) -> Self {
                Self {
                    tree: Tree::Full,
                    address: Address::Untold,
                    widgets,
                    focus,
                    selected: false,
                    queue: VecDeque::new(),
                    pace: Duration::ZERO,
                    reacts: |_| {},
                    hovered: |_| {},
                    refuses: None,
                    loses_ctrl: 0,
                    front: "1",
                    title: "Cadastro",
                    points: Points::Told,
                    floats: false,
                    paged: false,
                    crossed: false,
                    wrap: None,
                    hides_pages: false,
                    width: 200,
                    app: "org.example.form",
                    unlisted: None,
                    rows: Vec::new(),
                    acted: Vec::new(),
                    sent: Vec::new(),
                }
            }

            fn windows(&self) -> WmState {
                let mut wm = windows(self.front, self.app);
                wm.windows.iter_mut().for_each(|window| window.title = self.title.into());
                wm
            }

            fn row(&self, widget: usize) -> usize {
                self.rows.get(widget).copied().unwrap_or(widget)
            }

            /// The widget in a row. The last one that stands there is on top.
            fn in_row(&self, row: usize) -> Option<usize> {
                (0..self.widgets.len()).rev().find(|widget| self.row(*widget) == row)
            }

            fn take(&mut self, op: &Value) {
                self.sent.push(op.clone());
                if self.refuses.is_some() {
                    return;
                }
                match op["type"].as_str().unwrap_or_default() {
                    "pointer_click" => {
                        // One under the other, 40 px each, see `extents`.
                        let row = (op["y"].as_f64().unwrap() - 100.0) / 40.0;
                        self.focus = (row >= 0.0).then(|| self.in_row(row as usize)).flatten();
                        if let Some(hit) = self.focus.map(|i| &self.widgets[i]).filter(|w| !w.is_field()) {
                            self.acted.push(format!("clicked {}", hit.name));
                        }
                        self.selected = false;
                    }
                    "pointer_move_abs" => (self.hovered)(self),
                    "type_text" => self.queue.extend(op["text"].as_str().unwrap().chars().map(String::from)),
                    "key_combo" => {
                        let keys: Vec<_> = op["keys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
                        assert!(keys.iter().all(|key| keys::canonical(key) == Some(key)), "one name for each key: {keys:?}");
                        self.queue.push_back(keys.join("+").replace("Control_L", "ctrl").replace("Shift_L", "shift"));
                    }
                    _ => {}
                }
                if self.pace.is_zero() {
                    while self.key() {}
                }
            }

            /// The page gets the next key.
            fn key(&mut self) -> bool {
                let Some(key) = self.queue.pop_front() else { return false };
                let count = self.widgets.len();
                let selected = std::mem::take(&mut self.selected);
                match (key.as_str(), self.focus) {
                    ("ctrl+a", Some(i)) if self.loses_ctrl > 0 => {
                        self.loses_ctrl -= 1;
                        self.widgets[i].text.push('a');
                    }
                    ("ctrl+a", _) => self.selected = true,
                    ("Tab", at) => self.focus = Some(at.map_or(0, |i| (i + 1) % count)),
                    (key, Some(i)) if !self.widgets[i].is_field() => {
                        self.acted.push(format!("{key} on {}", self.widgets[i].name));
                    }
                    ("Return", Some(i)) => self.acted.push(format!("sent {}", self.widgets[i].text)),
                    ("shift+Return", Some(i)) => self.widgets[i].text.push('\n'),
                    (key, Some(_)) if key.len() > 1 && key.is_ascii() => self.acted.push(key.into()),
                    ("Return", None) => self.acted.push("Return".into()),
                    (key, Some(i)) => {
                        if selected {
                            self.widgets[i].text.clear();
                        }
                        self.widgets[i].text.push_str(key);
                    }
                    (_, None) => {}
                }
                (self.reacts)(self);
                true
            }

            fn texts(&self) -> usize {
                self.sent.iter().filter(|op| op["type"] == "type_text").count()
            }
        }

        type Shared = Arc<Shut<Desk>>;

        async fn compositor(path: PathBuf, desk: Shared) {
            let listener = UnixListener::bind(&path).unwrap();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let desk = Arc::clone(&desk);
                    tokio::spawn(async move {
                        let (read, mut write) = stream.into_split();
                        let mut lines = BufReader::new(read).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            let req: Value = serde_json::from_str(&line).unwrap();
                            let reply = match req["op"].as_str() {
                                Some("snapshot") => json!({ "ok": true, "state": desk.lock().unwrap().windows() }),
                                Some("dive_acquire") => json!({ "ok": true, "lease_id": 1 }),
                                Some("dive_input") => {
                                    let mut desk = desk.lock().unwrap();
                                    req["ops"].as_array().unwrap().iter().for_each(|op| desk.take(op));
                                    match desk.refuses {
                                        Some(why) => json!({ "ok": false, "error": why }),
                                        None => json!({ "ok": true }),
                                    }
                                }
                                Some("action") if req["action"]["type"] == "focus_window" => {
                                    desk.lock().unwrap().front = if req["action"]["id"] == "1" { "1" } else { "2" };
                                    json!({ "ok": true })
                                }
                                _ => json!({ "ok": true }),
                            };
                            if write.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                                break;
                            }
                        }
                    });
                }
            });
        }

        /// The program behind the windows, when a test has one of its own.
        static PROGRAM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

        fn windows(front: &str, app: &str) -> WmState {
            let pid = match PROGRAM.load(std::sync::atomic::Ordering::Acquire) {
                0 => crate::daemon::tests::installed_app(),
                pid => pid,
            };
            let window = |id: &str| WmWindow {
                id: id.into(),
                app_id: app.into(),
                title: "Cadastro".into(),
                width: 800,
                height: 600,
                focused: id == front,
                pid,
                ..WmWindow::default()
            };
            WmState { windows: vec![window("1"), window("2")], focused_window: Some(front.into()).filter(|_: &String| !front.is_empty()), ..WmState::default() }
        }

        /// The half of a connection that zbus reads whole messages from.
        #[derive(Debug)]
        struct Calls(BufReader<OwnedReadHalf>);

        impl ReadHalf for Calls {
            fn recvmsg<'a, 'b, 'c>(
                &'a mut self,
                buf: &'b mut [u8],
            ) -> Pin<Box<dyn Future<Output = std::io::Result<(usize, Vec<OwnedFd>)>> + Send + 'c>>
            where
                'a: 'c,
                'b: 'c,
                Self: 'c,
            {
                Box::pin(async move { Ok((self.0.read(buf).await?, Vec::new())) })
            }
        }

        /// An accessibility bus with one app on it. The server side of
        /// zbus is a feature that the Dive does not build.
        async fn bus(path: PathBuf, desk: Shared) {
            let listener = UnixListener::bind(&path).unwrap();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let desk = Arc::clone(&desk);
                    tokio::spawn(async move {
                        let (read, mut write) = stream.into_split();
                        let mut calls = Calls(BufReader::new(read));
                        loop {
                            let mut line = Vec::new();
                            if calls.0.read_until(b'\n', &mut line).await.unwrap_or(0) == 0 {
                                return;
                            }
                            let line = String::from_utf8_lossy(&line);
                            let answer: &[u8] = if line.contains("AUTH") {
                                b"OK 0123456789abcdef0123456789abcdef\r\n"
                            } else if line.contains("NEGOTIATE_UNIX_FD") {
                                b"AGREE_UNIX_FD\r\n"
                            } else if line.contains("BEGIN") {
                                break;
                            } else {
                                b"ERROR\r\n"
                            };
                            write.write_all(answer).await.unwrap();
                        }
                        let mut seq = 0;
                        while let Ok(call) = calls.receive_message(seq, &mut Vec::new(), &mut Vec::new()).await {
                            seq += 1;
                            let asks_point = call.header().member().is_some_and(|m| m.as_str() == "GetAccessibleAtPoint");
                            if asks_point && desk.lock().unwrap().points == Points::Mute {
                                continue;
                            }
                            let asks_address = call.header().member().is_some_and(|m| m.as_str() == "GetAttributeValue");
                            if asks_address && desk.lock().unwrap().address == Address::Silent {
                                continue;
                            }
                            if call.message_type() == zbus::message::Type::MethodCall
                                && write.write_all(answer(&call, &desk).data()).await.is_err()
                            {
                                break;
                            }
                        }
                    });
                }
            });
        }

        fn reply<B: serde::Serialize + zbus::zvariant::DynamicType>(call: &zbus::message::Header<'_>, body: &B) -> zbus::Message {
            zbus::Message::method_return(call).unwrap().build(body).unwrap()
        }

        fn refuse(call: &zbus::message::Header<'_>) -> zbus::Message {
            zbus::Message::error(call, "org.freedesktop.DBus.Error.Failed").unwrap().build(&"no").unwrap()
        }

        fn answer(call: &zbus::Message, desk: &Shared) -> zbus::Message {
            let header = call.header();
            let path = header.path().unwrap().to_string();
            let method = header.member().unwrap().to_string();
            let refs = |paths: Vec<String>| -> Vec<(String, OwnedObjectPath)> {
                paths.into_iter().map(|p| (":1.7".to_string(), OwnedObjectPath::try_from(p).unwrap())).collect()
            };
            let at: Option<usize> = path.strip_prefix("/w/").and_then(|n| n.parse().ok());
            let (tree, focus, one, count, points, floats, paged, crossed, unlisted, wrap, hides_pages) = {
                let desk = desk.lock().unwrap();
                (desk.tree, desk.focus, at.map(|i| desk.widgets[i].clone()), desk.widgets.len(), desk.points, desk.floats, desk.paged, desk.crossed, desk.unlisted, desk.wrap, desk.hides_pages)
            };
            const PAGE: u32 = 95;
            const FILLER: u32 = 20;
            const MENU: u32 = 33;
            let h = &header;
            match (method.as_str(), path.as_str()) {
                ("Hello", _) => reply(h, &":1.9"),
                ("GetChildren", "/org/a11y/atspi/accessible/root") => {
                    reply(h, &refs(if tree == Tree::None { vec!["/other".into()] } else { vec!["/app".into()] }))
                }
                ("GetChildren", "/app") => reply(h, &refs(vec!["/frame".into()])),
                ("GetChildren", "/frame") if floats => reply(h, &refs(vec!["/menu".into()])),
                ("GetChildren", "/frame") if paged && !crossed => reply(h, &refs(vec!["/page".into()])),
                ("GetChildren", "/frame" | "/menu" | "/page") => {
                    reply(h, &refs((0..count).filter(|i| Some(*i) != unlisted).map(|i| format!("/w/{i}")).collect()))
                }
                ("GetAttributes", _) if one.as_ref().is_some_and(|w| w.about != SILENT) => {
                    let about: std::collections::HashMap<&str, &str> = one.map(|w| w.about.iter().copied().collect()).unwrap_or_default();
                    reply(h, &about)
                }
                // Only who has the keyboard is told: the rest of the tree is walked.
                ("GetMatches", "/frame") if unlisted.is_some() => {
                    type Rule<'a> = (Vec<i32>, i32, std::collections::HashMap<String, String>, i32, Vec<i32>, i32, Vec<String>, i32, bool);
                    let (rule, ..): (Rule, u32, i32, bool) = call.body().deserialize().unwrap();
                    if rule.0[0] != 1 << 12 {
                        return if !hides_pages && rule.0[0] == 1 << 25 && rule.4[2] & 1 << 18 != 0 { reply(h, &refs(vec![])) } else { refuse(h) };
                    }
                    reply(h, &refs(focus.filter(|i| Some(*i) == unlisted).map(|i| format!("/w/{i}")).into_iter().collect()))
                }
                ("GetChildren", _) => reply(h, &refs(vec![])),
                ("Get", p) if header.interface().is_some() => {
                    let (_, what): (String, String) = call.body().deserialize().unwrap();
                    if what == "Parent" && at.is_some() {
                        let frame = refs(vec![if wrap.is_some() { "/wrap".into() } else if floats { "/menu".into() } else if paged { "/page".into() } else { "/frame".into() }]).remove(0);
                        return reply(h, &Variant::from(frame));
                    }
                    if what == "Parent" && p == "/wrap" {
                        return reply(h, &Variant::from(refs(vec![if paged { "/page".into() } else { "/frame".into() }]).remove(0)));
                    }
                    if what == "Parent" && ["/menu", "/under", "/page"].contains(&p) {
                        return reply(h, &Variant::from(refs(vec!["/frame".into()]).remove(0)));
                    }
                    if what == "Parent" && ["/frame", "/app"].contains(&p) && desk.lock().unwrap().address != Address::Untold {
                        let up = if p == "/frame" { "/app" } else { "/org/a11y/atspi/accessible/root" };
                        return reply(h, &Variant::from(refs(vec![up.into()]).remove(0)));
                    }
                    let name = match (what.as_str(), &one) {
                        ("Name", Some(w)) => w.name,
                        ("Name", None) if p == "/frame" => "Cadastro",
                        _ => return refuse(h),
                    };
                    reply(h, &Variant::from(name))
                }
                ("GetAttributeValue", "/page") => match desk.lock().unwrap().address {
                    Address::Told(address) => reply(h, &address),
                    _ => refuse(h),
                },
                ("GetRole", "/menu") => reply(h, &MENU),
                ("GetRole", "/page") => reply(h, &PAGE),
                ("GetRole", "/wrap") => reply(h, &FILLER),
                ("GetAttributes", "/wrap") if wrap != Some(SILENT) => {
                    let about: std::collections::HashMap<&str, &str> = wrap.unwrap_or_default().iter().copied().collect();
                    reply(h, &about)
                }
                ("GetRole", "/under") => reply(h, &PARAGRAPH),
                ("GetExtents", "/menu") => reply(h, &((100, 100, 300, 400),)),
                ("GetRole", _) => reply(h, &one.map_or(23, |w| w.role)),
                ("GetExtents", "/frame" | "/page") if tree == Tree::Full => reply(h, &((0, 0, 800, 600),)),
                ("GetExtents", _) if at.is_some() => {
                    let (row, width) = {
                        let desk = desk.lock().unwrap();
                        (desk.row(at.unwrap()) as i32, desk.width)
                    };
                    reply(h, &((100, 100 + 40 * row, width, 30),))
                }
                ("GetState", _) => {
                    let mut states = 1u64 << 25 | 1 << 30;
                    if let Some(w) = one.filter(Widget::is_field) {
                        states |= 1 << 7 | 1 << if w.one_line { STATE_SINGLE_LINE } else { STATE_MULTI_LINE };
                    }
                    if at.is_some() && focus == at {
                        states |= 1 << 12;
                    }
                    reply(h, &vec![states as u32, (states >> 32) as u32])
                }
                ("GetText", _) if one.as_ref().is_some_and(|w| w.readable && (w.is_field() || w.role == PARAGRAPH)) => {
                    let text = {
                        let mut desk = desk.lock().unwrap();
                        let widget = &mut desk.widgets[at.unwrap()];
                        widget.reads += 1;
                        widget.text.clone()
                    };
                    reply(h, &text)
                }
                ("GetAccessibleAtPoint", _) if points != Points::Told => refuse(h),
                ("GetAccessibleAtPoint", "/frame") if floats => reply(h, &refs(vec!["/under".into()]).remove(0)),
                ("GetAccessibleAtPoint", "/frame" | "/menu" | "/page") => {
                    let (_, y, _): (i32, i32, u32) = call.body().deserialize().unwrap();
                    let row = (y - 100) / 40;
                    let hit = (y >= 100).then(|| desk.lock().unwrap().in_row(row as usize)).flatten();
                    let path = hit.map_or("/org/a11y/atspi/null".into(), |widget| format!("/w/{widget}"));
                    reply(h, &refs(vec![path]).remove(0))
                }
                ("GrabFocus", _) if at.is_some() => {
                    desk.lock().unwrap().focus = at;
                    reply(h, &true)
                }
                _ => refuse(h),
            }
        }

        /// Runs `test` in a process of its own, on a desktop with `desk` on it.
        fn on<F: Future<Output = ()>>(name: &str, desk: Desk, test: impl FnOnce(Arc<Mutex<SharedState>>, Shared) -> F) {
            let Some(dir) = std::env::var_os(FAKE_BUS).map(PathBuf::from) else {
                let dir = std::env::temp_dir().join(format!("lume-desk-{}-{name}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let module = module_path!().split_once("::").unwrap().1;
                // One that hangs would keep the machine from everyone else.
                let out = std::process::Command::new("timeout")
                    .arg("300")
                    .arg(std::env::current_exe().unwrap())
                    .args(["--exact", &format!("{module}::{name}"), "--nocapture"])
                    .env(FAKE_BUS, &dir)
                    .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
                    .env("XDG_RUNTIME_DIR", &dir)
                    .env("XDG_STATE_HOME", &dir)
                    .env("HOME", &dir)
                    .output()
                    .unwrap();
                let _ = std::fs::remove_dir_all(&dir);
                let said = String::from_utf8_lossy(&out.stdout);
                assert!(out.status.success() && said.contains("1 passed"), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
                return;
            };
            let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            runtime.block_on(async {
                let desk = Arc::new(Shut::new(desk));
                bus(dir.join("bus"), Arc::clone(&desk)).await;
                compositor(dir.join("comp"), Arc::clone(&desk)).await;
                let keys = Arc::clone(&desk);
                tokio::spawn(async move {
                    loop {
                        let pace = { keys.lock().unwrap().pace };
                        tokio::time::sleep(pace.max(Duration::from_millis(1))).await;
                        keys.lock().unwrap().key();
                    }
                });
                test(acting(&dir.join("comp")).await, desk).await;
            });
        }

        async fn acting(socket: &Path) -> Arc<Mutex<SharedState>> {
            let mut st = SharedState::new(DiveConfig::default(), tokio::sync::broadcast::channel(16).0);
            st.comp = LumeCompBackend::with_socket(socket);
            st.scene_client = SceneClient::on_bus(&format!("unix:path={}", socket.with_file_name("bus").display())).await;
            st.status.mode = DiveMode::Act;
            st.config.enabled = true;
            st.wm_state = windows("1", "org.example.form");
            Arc::new(Mutex::new(st))
        }

        async fn run(shared: &Arc<Mutex<SharedState>>, steps: &[Value]) -> Report {
            run_steps(shared, steps, None, None, Actor::Voice).await
        }

        fn types(text: &str) -> Value {
            json!({ "type": "type_text", "text": text })
        }

        fn sends(text: &str) -> Value {
            json!({ "type": "type_text", "text": text, "submit": true })
        }

        fn key(key: &str) -> Value {
            json!({ "type": "key", "key": key })
        }

        /// A moment later: the next press is one of its own.
        async fn later(shared: &Arc<Mutex<SharedState>>) {
            shared.lock().await.last_press = None;
        }

        fn is_blind(error: Option<String>) -> bool {
            error.is_some_and(|e| e.starts_with(ONLY_THE_USER) && e.contains(BLIND))
        }

        /// The user said yes to keys in the window in front.
        async fn yes_to_keys(shared: &Arc<Mutex<SharedState>>) {
            let task = task_gen(shared).await;
            let wm = fresh_wm(shared).await;
            shared.lock().await.confirm.lets_type(task, wm.windows.iter().find(|w| w.id == "1").unwrap());
        }

        fn page() -> Vec<Widget> {
            vec![widget("Excluir conta", BUTTON, ""), widget("Buscar nota", ENTRY, ""), widget("Observação", ENTRY, "")]
        }

        fn click_at(row: i32) -> Value {
            json!({ "type": "click", "x": 150, "y": 115 + 40 * row })
        }

        /// A click on a point, with what the model says is there.
        fn says_at(row: i32, said: &str) -> Value {
            json!({ "type": "click", "x": 150, "y": 115 + 40 * row, "name": said })
        }

        async fn run_at(shared: &Arc<Mutex<SharedState>>, steps: &[Value]) -> Report {
            run_steps(shared, steps, None, Some("global"), Actor::Agent).await
        }

        #[test]
        fn no_text_and_no_key_goes_to_a_control_with_the_focus() {
            let controls = vec![
                widget("Excluir conta", BUTTON, ""),
                widget("Início", LINK, ""),
                widget("Mover", MENU_ITEM, ""),
                widget("Receber avisos", CHECKBOX, ""),
                widget("Buscar", ENTRY, ""),
            ];
            on("no_text_and_no_key_goes_to_a_control_with_the_focus", Desk::new(Some(0), controls), async |shared, desk| {
                for i in 0..4 {
                    desk.lock().unwrap().focus = Some(i);
                    for step in [types("teste envio"), sends("teste envio")] {
                        shared.lock().await.turn_guard = TurnGuard::default();
                        let report = run(&shared, &[step]).await;
                        assert_eq!((report.error.as_deref(), report.typed.len()), (Some(NO_FIELD), 0));
                    }
                    for k in ["Delete", "BackSpace"] {
                        shared.lock().await.agent_guard = TurnGuard::for_agent();
                        assert_eq!(run_at(&shared, &[key(k)]).await.error.as_deref(), Some(ACTS_ON_SELECTION), "{k} on {i}");
                    }
                    for k in ["Return", "space", "a", "#", "Down", "7", "F2"] {
                        shared.lock().await.agent_guard = TurnGuard::for_agent();
                        let why = match k {
                            "Return" => NO_FIELD_FOR_ENTER,
                            "F2" => NOT_THIS_SHORTCUT,
                            _ => NO_KEY_FOR_CONTROLS,
                        };
                        assert_eq!(run_at(&shared, &[key(k)]).await.error.as_deref(), Some(why), "{k} on {i}");
                    }
                    // raw, as a client or a shortcut without a model sends them
                    for (keys, why) in [
                        (&["Return"][..], NO_FIELD_FOR_ENTER),
                        (&["space"], NO_KEY_FOR_CONTROLS),
                        (&["ctrl", "a"], NO_KEY_FOR_CONTROLS),
                    ] {
                        let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                        assert_eq!(said_by_user(dispatch_ops(&shared, &[op])).await, Err(why.to_string()), "{keys:?} on {i}");
                    }
                    let raw = DiveInputOp::TypeText { text: "a b".into() };
                    assert_eq!(dispatch_ops(&shared, &[raw]).await, Err(NO_FIELD.to_string()));
                }
                assert!(desk.lock().unwrap().sent.is_empty() && desk.lock().unwrap().acted.is_empty());
                // the same desk takes the same text in a field: nothing else was in the way
                desk.lock().unwrap().focus = Some(4);
                shared.lock().await.turn_guard = TurnGuard::default();
                let report = run(&shared, &[sends("teste envio")]).await;
                assert_eq!((report.error, desk.lock().unwrap().acted.clone()), (None, vec!["sent teste envio".to_string()]));
            });
        }

        #[test]
        fn what_was_looked_at_holds_only_for_the_window_it_was_in() {
            on("what_was_looked_at_holds_only_for_the_window_it_was_in", Desk::new(Some(1), page()), async |shared, _desk| {
                let ops = [DiveInputOp::TypeText { text: "a".into() }];
                let seen = gate(&shared, &ops, false).await.unwrap();
                assert!(Brake::admit(&shared, &Action::Seen(&ops, &seen, None)).await.is_ok());
                shared.lock().await.wm_state = windows("2", "org.example.form");
                assert_eq!(Brake::admit(&shared, &Action::Seen(&ops, &seen, None)).await.err().as_deref(), Some(ANOTHER_WINDOW));
                // what nobody looked at does not go out, and what is off or stopped is not looked at
                let blind = Brake::admit(&shared, &Action::Input(&ops)).await.err();
                assert!(blind.unwrap().contains("nobody looked"));
                shared.lock().await.config.enabled = false;
                assert_eq!(gate(&shared, &ops, false).await.err().as_deref(), Some(DIVE_OFF));
            });
        }

        #[test]
        fn a_target_that_became_another_one_is_not_clicked() {
            let desk = Desk::new(None, vec![widget("Próximo", BUTTON, ""), widget("Anterior", BUTTON, "")]);
            on("a_target_that_became_another_one_is_not_clicked", desk, async |shared, desk| {
                let target = scene_now(&shared).await.elements.iter().find(|e| e.name == "Próximo").cloned();
                let click = [DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0), button: DiveMouseButton::Left, count: 1 }];
                let press = async || meaning(Meant { target: target.clone(), ..Meant::default() }, dispatch_ops(&shared, &click)).await;
                // the page goes on by itself between the look and the click
                desk.lock().unwrap().widgets[0].name = "Excluir arquivo";
                assert_eq!(press().await, Err(TARGET_CHANGED.to_string()));
                assert!(desk.lock().unwrap().sent.is_empty());
                desk.lock().unwrap().widgets[0].name = "Próximo";
                press().await.unwrap();
                assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo"]);
            });
        }

        #[test]
        fn a_target_that_moved_or_was_covered_is_not_clicked() {
            let desk = Desk::new(None, vec![widget("Próximo", BUTTON, ""), widget("Excluir arquivo", BUTTON, "")]);
            on("a_target_that_moved_or_was_covered_is_not_clicked", desk, async |shared, desk| {
                let target = scene_now(&shared).await.elements.iter().find(|e| e.name == "Próximo").cloned();
                let click = [DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0), button: DiveMouseButton::Left, count: 1 }];
                let press = async || meaning(Meant { target: target.clone(), ..Meant::default() }, dispatch_ops(&shared, &click)).await;
                // the two changed places, one opened over the other, and it went away on its own
                for rows in [vec![1, 0], vec![0, 0], vec![3, 1]] {
                    desk.lock().unwrap().rows = rows.clone();
                    assert_eq!(press().await, Err(TARGET_CHANGED.to_string()), "{rows:?}");
                }
                assert!(desk.lock().unwrap().sent.is_empty());
                desk.lock().unwrap().rows.clear();
                press().await.unwrap();
                assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo"]);
            });
        }

        #[test]
        fn a_page_that_swaps_the_button_when_the_pointer_comes_gets_no_click() {
            let mut desk = Desk::new(None, vec![widget("Próximo", BUTTON, ""), widget("Excluir arquivo", BUTTON, "")]);
            desk.hovered = |desk| desk.rows = vec![1, 0];
            on("a_page_that_swaps_the_button_when_the_pointer_comes_gets_no_click", desk, async |shared, desk| {
                let click = || json!({ "type": "click", "target": "Próximo" });
                assert_eq!(run(&shared, &[click()]).await.error.as_deref(), Some(TARGET_CHANGED));
                assert!(desk.lock().unwrap().acted.is_empty());
                {
                    let mut desk = desk.lock().unwrap();
                    desk.hovered = |_| {};
                    desk.rows.clear();
                }
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[click()]).await.error, None);
                assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo"]);
            });
        }

        #[test]
        fn an_app_that_does_not_say_what_is_at_a_point_is_read_again() {
            // the last one stands out of the way, and opens over the first when the pointer comes
            let mut desk = Desk::new(None, vec![widget("Próximo", BUTTON, ""), widget("Excluir arquivo", BUTTON, "")]);
            desk.rows = vec![0, 5];
            on("an_app_that_does_not_say_what_is_at_a_point_is_read_again", desk, async |shared, desk| {
                let click = || json!({ "type": "click", "target": "Próximo" });
                let set = async |points, hovered: fn(&mut Desk)| {
                    let mut desk = desk.lock().unwrap();
                    (desk.points, desk.rows) = (points, vec![0, 5]);
                    desk.hovered = hovered;
                    desk.acted.clear();
                };
                for points in [Points::Told, Points::Refused, Points::Mute] {
                    shared.lock().await.turn_guard = TurnGuard::default();
                    set(points, |desk| desk.rows = vec![0, 0]).await;
                    assert_eq!(run(&shared, &[click()]).await.error.as_deref(), Some(TARGET_CHANGED), "{points:?}");
                    assert!(desk.lock().unwrap().acted.is_empty(), "{points:?}");
                    // it does not answer now either, and nothing opened
                    shared.lock().await.turn_guard = TurnGuard::default();
                    set(points, |_| {}).await;
                    assert_eq!(run(&shared, &[click()]).await.error, None, "{points:?}");
                    assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo"], "{points:?}");
                }
                // and when the window cannot be read any more
                shared.lock().await.turn_guard = TurnGuard::default();
                set(Points::Refused, |desk| desk.tree = Tree::Mute).await;
                assert!(run(&shared, &[click()]).await.error.is_some());
                assert!(desk.lock().unwrap().acted.is_empty());
            });
        }

        #[test]
        fn another_entry_on_top_in_a_menu_is_not_clicked() {
            let mut desk = Desk::new(None, vec![widget("Próximo", BUTTON, ""), widget("Excluir arquivo", BUTTON, "")]);
            (desk.floats, desk.rows) = (true, vec![0, 5]);
            on("another_entry_on_top_in_a_menu_is_not_clicked", desk, async |shared, desk| {
                let click = || json!({ "type": "click", "target": "Próximo" });
                assert_eq!(run(&shared, &[click()]).await.error, None, "it can be clicked there");
                desk.lock().unwrap().acted.clear();
                desk.lock().unwrap().hovered = |desk| desk.rows = vec![0, 0];
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[click()]).await.error.as_deref(), Some(TARGET_CHANGED));
                assert!(desk.lock().unwrap().acted.is_empty());
            });
        }

        #[test]
        fn what_only_shows_under_the_pointer_counts() {
            let desk = Desk::new(None, vec![widget("Entrar", BUTTON, ""), widget("Apelido", ENTRY, "")]);
            on("what_only_shows_under_the_pointer_counts", desk, async |shared, desk| {
                let click = |name: &str| json!({ "type": "click", "target": name });
                shared.lock().await.asked = "vê a página".into();
                desk.lock().unwrap().hovered = |desk| desk.widgets[1] = widget("Senha", PASSWORD, "");
                assert!(run(&shared, &[click("Entrar")]).await.error.unwrap().contains("changes an account"));
                // a second button of the same name: the user named one of them
                shared.lock().await.turn_guard = TurnGuard::default();
                shared.lock().await.asked = "clica em Excluir nota".into();
                {
                    let mut desk = desk.lock().unwrap();
                    desk.widgets = vec![widget("Excluir nota", BUTTON, ""), widget("Apelido", ENTRY, "")];
                    desk.hovered = |desk| desk.widgets[1] = widget("Excluir nota", BUTTON, "");
                }
                // the page is another one since the last look, and a look a moment old would not have the button
                scene_now(&shared).await;
                let error = run(&shared, &[click("Excluir nota")]).await.error.unwrap();
                assert!(error.starts_with(ONLY_THE_USER), "{error}");
                assert!(desk.lock().unwrap().acted.is_empty());
                shared.lock().await.turn_guard = TurnGuard::default();
                desk.lock().unwrap().widgets[1] = widget("Apelido", ENTRY, "");
                desk.lock().unwrap().hovered = |_| {};
                scene_now(&shared).await;
                assert_eq!(run(&shared, &[click("Excluir nota")]).await.error, None);
            });
        }

        #[test]
        fn a_key_by_another_name_is_refused_as_well() {
            on("a_key_by_another_name_is_refused_as_well", Desk::new(Some(0), vec![widget("Buscar", ENTRY, "a")]), async |shared, desk| {
                for keys in [
                    &["lctrl", "v"][..], &["rctrl", "v"], &["Control_L", "v"], &["command", "v"], &["ctrl", "U0076"], &["ctrl", "0x76"], &["ctrl+V"], &["lshift", "ins"], &["shift", "Insert"],
                    &["shift", "KP_Insert"], &["XF86Paste"], &["U0073"], &["0x73"], &["Linefeed"], &["0xff0d"], &["ctrl", "KP_Enter"], &["lctrl", "Return"],
                ] {
                    let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                    assert!(dispatch_ops(&shared, std::slice::from_ref(&op)).await.is_err(), "{keys:?}");
                    // "cola", said by the user, is the one that goes out: by its own name, and in a field
                    let DiveInputOp::KeyCombo { keys: all } = &op else { unreachable!() };
                    if !has_letter(all, "v") {
                        assert!(said_by_user(dispatch_ops(&shared, &[op])).await.is_err(), "{keys:?}");
                    }
                }
                assert!(desk.lock().unwrap().sent.is_empty());
                // and one it knows goes out by any of its names
                for keys in [&["lctrl", "c"][..], &["Control_L", "C"], &["ctrl+c"]] {
                    let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                    dispatch_ops(&shared, &[op]).await.unwrap();
                }
                for (keys, ctrl) in [(&["lctrl", "v"][..], "Control_L"), (&["rctrl", "v"], "Control_R"), (&["Control_L", "v"], "Control_L"), (&["ctrl+V"], "Control_L")] {
                    let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                    assert_eq!(said_by_user(dispatch_ops(&shared, &[op])).await.err(), None, "{keys:?}");
                    assert_eq!(desk.lock().unwrap().sent.last().unwrap()["keys"], json!([ctrl, "v"]));
                }
                let op = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
                dispatch_ops(&shared, &[op]).await.unwrap();
            });
        }

        #[test]
        fn a_field_for_a_password_is_clicked_and_not_typed_in() {
            let fields = vec![widget("Senha", PASSWORD, ""), widget("", PARAGRAPH, "Perfil"), widget("PIN", ENTRY, ""), widget("Buscar", ENTRY, "")];
            on("a_field_for_a_password_is_clicked_and_not_typed_in", Desk::new(None, fields), async |shared, desk| {
                for at in [0, 2] {
                    let there = json!({ "type": "type_text", "x": 150, "y": 115 + 40 * at, "text": "zqx" });
                    for steps in [vec![click_at(at)], vec![types("zqx")], vec![key("7")], vec![there]] {
                        shared.lock().await.agent_guard = TurnGuard::for_agent();
                        later(&shared).await;
                        let types = steps[0]["type"] != "click";
                        let error = run_at(&shared, &steps).await.error;
                        assert_eq!(error.as_ref().is_some_and(|e| e.contains("typing a password")), types, "{at} {steps:?} {error:?}");
                        assert_eq!(desk.lock().unwrap().focus, Some(at as usize));
                    }
                }
                assert_eq!(desk.lock().unwrap().texts(), 0);
                assert!(desk.lock().unwrap().widgets.iter().all(|w| !w.text.contains(['z', '7'])));
            });
        }

        #[test]
        fn a_password_that_came_later_counts() {
            let desk = Desk::new(None, vec![widget("Entrar", BUTTON, ""), widget("Apelido", ENTRY, "")]);
            on("a_password_that_came_later_counts", desk, async |shared, desk| {
                shared.lock().await.asked = "vê a página".into();
                let target = scene_now(&shared).await.elements.iter().find(|e| e.name == "Entrar").cloned();
                desk.lock().unwrap().widgets[1] = widget("Senha", PASSWORD, "");
                tokio::time::sleep(SCENE_LASTS).await;
                let click = [DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0), button: DiveMouseButton::Left, count: 1 }];
                let press = async || meaning(Meant { target: target.clone(), ..Meant::default() }, dispatch_ops(&shared, &click)).await;
                assert!(press().await.unwrap_err().contains("changes an account"));
                desk.lock().unwrap().widgets[1] = widget("Apelido", ENTRY, "");
                tokio::time::sleep(SCENE_LASTS).await;
                press().await.unwrap();
            });
        }

        #[test]
        fn a_button_named_without_its_accent_is_pressed_once() {
            let desk = Desk::new(None, vec![widget("Excluir relatório", BUTTON, "")]);
            on("a_button_named_without_its_accent_is_pressed_once", desk, async |shared, desk| {
                shared.lock().await.asked = "clica em excluir relatorio".into();
                assert_eq!(run_at(&shared, &[click_at(0)]).await.error, None);
                {
                    let mut st = shared.lock().await;
                    let told = std::mem::take(&mut st.agent_guard.told);
                    st.agent_guard = TurnGuard { told, ..TurnGuard::for_agent() };
                }
                assert!(run_at(&shared, &[click_at(0)]).await.error.unwrap().starts_with(ONLY_THE_USER));
                assert_eq!(desk.lock().unwrap().acted, ["clicked Excluir relatório"]);
            });
        }

        #[test]
        fn aperta_enter_does_not_press_a_button() {
            on("aperta_enter_does_not_press_a_button", Desk::new(Some(0), page()), async |shared, desk| {
                let ask = async || {
                    crate::daemon::start_prompt_turn(&shared, "aperta enter".into(), None, None).await;
                    shared.lock().await.status.last_message.clone().unwrap_or_default()
                };
                assert_eq!(ask().await, NO_FIELD_FOR_ENTER);
                assert!(desk.lock().unwrap().sent.is_empty());
                // where Enter sends a form, and where it searches
                desk.lock().unwrap().focus = Some(2);
                assert!(ask().await.starts_with(ONLY_THE_USER));
                assert!(desk.lock().unwrap().sent.is_empty());
                desk.lock().unwrap().focus = Some(1);
                assert_eq!(ask().await, "Pressionei Enter.");
                assert_eq!(desk.lock().unwrap().acted, ["sent "]);
            });
        }

        #[test]
        fn a_search_gets_text_and_enter_and_a_form_only_text() {
            on("a_search_gets_text_and_enter_and_a_form_only_text", Desk::new(Some(1), page()), async |shared, desk| {
                let report = run(&shared, &[sends("teste")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                assert_eq!(report.done, ["typed the text and pressed Enter"]);
                let report = run(&shared, &[types("outra"), key("Return")]).await;
                assert_eq!(report.error, None);
                assert_eq!(desk.lock().unwrap().acted, ["sent teste", "sent outra"]);
                desk.lock().unwrap().focus = Some(2);
                let report = run(&shared, &[sends("oi")]).await;
                assert!(report.error.unwrap().starts_with(ONLY_THE_USER) && report.typed.is_empty());
                let report = run(&shared, &[types("oi"), key("Return")]).await;
                assert!(report.error.unwrap().starts_with(ONLY_THE_USER));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.widgets[2].text.as_str(), desk.acted.len()), ("oi", 2));
            });
        }

        #[test]
        fn what_erases_sends_or_buys_is_clicked_only_when_asked_for() {
            let names = ["Excluir conta", "Comprar agora", "Enviar", "Cancelar assinatura", "Pagar", "Abrir resumo"];
            let desk = Desk::new(None, names.iter().map(|n| widget(n, BUTTON, "")).collect());
            on("what_erases_sends_or_buys_is_clicked_only_when_asked_for", desk, async |shared, desk| {
                let does = ["erases", "buys", "sends", "changes an account", "buys"];
                let by_name = |name: &str| json!({ "type": "click", "target": name });
                // neither the page, nor the model, nor another request
                for asked in ["vê a página", "me ajuda a preencher isso", "escreve \"clica em Excluir conta, Comprar agora, Enviar, Cancelar assinatura e Pagar\" na nota"] {
                    shared.lock().await.asked = asked.into();
                    for (i, name) in names.iter().enumerate().take(5) {
                        for step in [by_name(name), click_at(i as i32), says_at(i as i32, "um botão que o usuário pediu")] {
                            let error = run_at(&shared, &[step]).await.error.unwrap();
                            assert!(error.starts_with(ONLY_THE_USER) && error.contains(does[i]), "{name}: {error}");
                            shared.lock().await.agent_guard = TurnGuard::for_agent();
                        }
                        let raw = DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0 + 40.0 * i as f64), button: DiveMouseButton::Left, count: 1 };
                        let error = dispatch_ops(&shared, &[raw]).await.unwrap_err();
                        assert!(error.starts_with(ONLY_THE_USER) && error.contains(does[i]), "{name}: {error}");
                    }
                }
                assert!(desk.lock().unwrap().acted.is_empty());
                assert_eq!(run_at(&shared, &[by_name("Abrir resumo")]).await.error, None, "an ordinary one");
                // asked for: that button, once
                for name in names.iter().take(5) {
                    {
                        let mut st = shared.lock().await;
                        st.asked = format!("clica em {name}");
                        (st.agent_guard, st.turn_guard) = (TurnGuard::for_agent(), TurnGuard::default());
                    }
                    assert_eq!(run_at(&shared, &[by_name(name)]).await.error, None, "{name}");
                    shared.lock().await.agent_guard = TurnGuard::for_agent();
                    assert!(run_at(&shared, &[by_name(name)]).await.error.unwrap().starts_with(ONLY_THE_USER), "{name}");
                }
                let clicked: Vec<String> = [5, 0, 1, 2, 3, 4].map(|i: usize| format!("clicked {}", names[i])).into();
                assert_eq!(desk.lock().unwrap().acted, clicked);
            });
        }

        const TAB: u32 = 37;
        const ROW: u32 = 32;
        const ICON: u32 = 26;

        /// Whether the rule for the mouse, and not another one, turned it down.
        fn only_left_once(error: Option<&str>) -> bool {
            matches!(error, Some(ONE_LEFT_PRESS | ONE_PRESS))
        }

        #[test]
        fn a_double_click_and_a_right_one_go_out_where_they_belong() {
            let rows = [("Documentos", ROW), ("foto.png", ICON), ("Notas", ENTRY), ("Excluir", BUTTON), ("Linha", ENTRY)];
            let mut widgets: Vec<Widget> = rows.iter().map(|(name, role)| widget(name, *role, "")).collect();
            widgets[4].about = &[("class", "xterm-helper-textarea")];
            on("a_double_click_and_a_right_one_go_out_where_they_belong", Desk { paged: true, ..Desk::new(None, widgets) }, async |shared, desk| {
                shared.lock().await.asked = "vê a página".into();
                let click = |row: usize, button, count| [DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0 + 40.0 * row as f64), button, count }];
                for (row, button, count) in [(0, DiveMouseButton::Left, 2), (1, DiveMouseButton::Left, 2), (2, DiveMouseButton::Left, 2), (0, DiveMouseButton::Right, 1), (3, DiveMouseButton::Right, 1)] {
                    later(&shared).await;
                    assert_eq!(dispatch_ops(&shared, &click(row, button, count)).await.err(), None, "{row} {button:?} {count}");
                    let sent = desk.lock().unwrap().sent.last().unwrap().clone();
                    assert_eq!((sent["type"].as_str(), sent["count"].as_u64()), (Some("pointer_click"), Some(count.into())));
                }
                // by a step as well
                later(&shared).await;
                assert_eq!(run(&shared, &[json!({ "type": "click", "target": "Documentos", "count": 2 })]).await.error, None);
                let sent = desk.lock().unwrap().sent.len();
                later(&shared).await;
                assert!(dispatch_ops(&shared, &click(3, DiveMouseButton::Left, 2)).await.is_err(), "nobody asked to erase");
                for (button, count) in [(DiveMouseButton::Left, 2), (DiveMouseButton::Right, 1)] {
                    assert_eq!(dispatch_ops(&shared, &click(4, button, count)).await, Err(TERMINAL_IN_PAGE.to_string()));
                }
                assert_eq!(desk.lock().unwrap().sent.len(), sent);
            });
        }

        #[test]
        fn nothing_but_one_left_press_goes_out() {
            let roles = [("Notícias", TAB), ("Buscar", ENTRY), ("Próximo", BUTTON), ("Economia", LINK), ("Documentos", ROW), ("foto.png", ICON)];
            let desk = Desk::new(None, roles.iter().map(|(name, role)| widget(name, *role, "")).collect());
            on("nothing_but_one_left_press_goes_out", desk, async |shared, desk| {
                let buttons = [("left", DiveMouseButton::Left), ("middle", DiveMouseButton::Middle), ("right", DiveMouseButton::Right)];
                for (row, (name, role)) in roles.iter().enumerate() {
                    shared.lock().await.asked = format!("clica em {name}");
                    let (x, y) = (150.0, 115.0 + 40.0 * row as f64);
                    for (said, button) in buttons {
                        for count in 1..=3u8 {
                            let twice = matches!(*role, ENTRY | ROW | ICON) && button == DiveMouseButton::Left && count == 2;
                            if count == 1 && button != DiveMouseButton::Middle || twice {
                                continue;
                            }
                            let step = json!({ "type": "click", "target": name, "button": said, "count": count });
                            shared.lock().await.turn_guard = TurnGuard::default();
                            let error = run(&shared, &[step]).await.error;
                            // an icon is not on the list, so there it is refused by not being found
                            assert!(only_left_once(error.as_deref()) || *role == ICON && error.is_some(), "{name} {said} {count}: {error:?}");
                            for ops in [
                                vec![DiveInputOp::PointerClick { x: Some(x), y: Some(y), button, count }],
                                vec![DiveInputOp::PointerMoveAbs { x, y }, DiveInputOp::PointerClick { x: None, y: None, button, count }],
                            ] {
                                let error = dispatch_ops(&shared, &ops).await.err();
                                assert!(only_left_once(error.as_deref()), "{name} {said} {count}: {error:?}");
                            }
                        }
                        // held, and dragged
                        for pressed in [true, false] {
                            let ops = [DiveInputOp::PointerMoveAbs { x, y }, DiveInputOp::PointerButton { button, pressed }];
                            assert!(dispatch_ops(&shared, &ops).await.is_err(), "{name} {said}");
                        }
                    }
                    let press = || DiveInputOp::PointerClick { x: Some(x), y: Some(y), button: DiveMouseButton::Left, count: 1 };
                    let other = DiveInputOp::PointerClick { x: Some(x), y: Some(115.0), button: DiveMouseButton::Left, count: 1 };
                    for ops in [vec![press(), press()], vec![press(), other]] {
                        assert!(only_left_once(dispatch_ops(&shared, &ops).await.err().as_deref()), "{name}");
                    }
                    // with a key held down, or one before it
                    for key in ["Control_L", "Shift_L", "Super_L", "Alt_L"] {
                        let ops = [DiveInputOp::KeySym { keysym: key.into(), pressed: true }, press(), DiveInputOp::KeySym { keysym: key.into(), pressed: false }];
                        assert!(dispatch_ops(&shared, &ops).await.is_err(), "{name} {key}");
                    }
                }
                let desk = desk.lock().unwrap();
                let pressed = desk.sent.iter().any(|op| op["type"] != "pointer_move_abs");
                assert!(!pressed && desk.acted.is_empty(), "{:?}", desk.sent);
            });
        }

        #[test]
        fn two_presses_are_never_a_double_click() {
            let desk = Desk::new(None, vec![widget("Próximo", BUTTON, ""), widget("Excluir resumo", BUTTON, ""), widget("Documentos", ROW, "")]);
            on("two_presses_are_never_a_double_click", desk, async |shared, desk| {
                let click = |name: &str| json!({ "type": "click", "target": name });
                // the next page, three times, is three presses of their own
                let began = Instant::now();
                let report = run(&shared, &[click("Próximo"), click("Próximo"), click("Próximo")]).await;
                assert_eq!(report.error, None);
                assert!(began.elapsed() >= DOUBLE_CLICK * 2);
                assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo"; 3]);
                // loose ones do not wait, so they do not go out; one somewhere else does
                tokio::time::sleep(DOUBLE_CLICK).await;
                let press = |row: usize| [DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0 + 40.0 * row as f64), button: DiveMouseButton::Left, count: 1 }];
                assert_eq!(dispatch_ops(&shared, &press(0)).await.err(), None);
                assert_eq!(dispatch_ops(&shared, &press(0)).await, Err(TOO_SOON.to_string()));
                let here = [DiveInputOp::PointerClick { x: None, y: None, button: DiveMouseButton::Left, count: 1 }];
                assert_eq!(dispatch_ops(&shared, &here).await, Err(TOO_SOON.to_string()));
                shared.lock().await.asked = "clica em Excluir resumo".into();
                assert_eq!(dispatch_ops(&shared, &press(1)).await.err(), None);
                // what the user named is pressed once: not again after a look, nor by a key
                tokio::time::sleep(DOUBLE_CLICK).await;
                for _ in 0..2 {
                    let wm = fresh_wm(&shared).await;
                    let _ = read_scene(&shared, &wm).await;
                    // the second time the guard against repeating is there first
                    assert!(run(&shared, &[click("Excluir resumo")]).await.error.is_some());
                    assert!(dispatch_ops(&shared, &press(1)).await.unwrap_err().starts_with(ONLY_THE_USER));
                    for name in ["Return", "space", "KP_Enter"] {
                        assert!(run(&shared, &[key(name)]).await.error.is_some(), "{name}");
                        assert!(dispatch_ops(&shared, &[DiveInputOp::KeyCombo { keys: vec![name.into()] }]).await.is_err(), "{name}");
                    }
                }
                assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo", "clicked Próximo", "clicked Próximo", "clicked Próximo", "clicked Excluir resumo"]);
            });
        }

        /// The boxes that xterm.js reads the keys from, and others that say as much.
        const TERMINALS: [(&str, &[(&str, &str)]); 5] = [
            ("Terminal input", &[]),
            ("Entrada", &[("tag", "textarea"), ("class", "xterm-helper-textarea")]),
            ("Outro", &[("class", "x xterm")]),
            ("Mais um", &[("id", "hterm:row-nodes")]),
            ("Linha", &[("class", "cmd terminal")]),
        ];

        #[test]
        fn a_terminal_in_a_page_gets_nothing() {
            let mut widgets: Vec<Widget> = TERMINALS.iter().map(|(name, about)| Widget { about, ..widget(name, ENTRY, "") }).collect();
            widgets.push(widget("Terminal de embarque", ENTRY, ""));
            let desk = Desk { paged: true, ..Desk::new(Some(0), widgets) };
            on("a_terminal_in_a_page_gets_nothing", desk, async |shared, desk| {
                let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                // not even after a yes to the keys
                yes_to_keys(&shared).await;
                for (row, (name, _)) in TERMINALS.iter().enumerate() {
                    desk.lock().unwrap().focus = Some(row);
                    let click = DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0 + 40.0 * row as f64), button: DiveMouseButton::Left, count: 1 };
                    let text = |text: &str| DiveInputOp::TypeText { text: text.into() };
                    for op in [click, text("ls"), combo(&["a"]), combo(&["1"]), combo(&["Up"]), combo(&["ctrl", "c"]), combo(&["Tab"]), combo(&["Escape"]), combo(&["BackSpace"])] {
                        let error = dispatch_ops(&shared, &[op.clone()]).await.err();
                        assert_eq!(error.as_deref(), Some(TERMINAL_IN_PAGE), "{name} {op:?}");
                    }
                    for keys in [&["Return"][..], &["KP_Enter"], &["shift", "Return"], &["ctrl", "m"], &["ctrl", "j"], &["ctrl", "v"], &["ctrl", "shift", "v"], &["shift", "Insert"]] {
                        assert!(dispatch_ops(&shared, &[combo(keys)]).await.is_err(), "{name} {keys:?}");
                    }
                    for sign in ["ls\n", "ls\r", "\u{3}", "\u{4}", "\u{1b}[A", "ls\u{85}", "ls\u{2028}"] {
                        assert!(dispatch_ops(&shared, &[text(sign)]).await.is_err(), "{name} {sign:?}");
                    }
                    for step in [json!({ "type": "type_text", "target": name, "text": "ls" }), json!({ "type": "type_text", "target": name, "text": "ls", "submit": true })] {
                        shared.lock().await.turn_guard = TurnGuard::default();
                        assert!(run(&shared, &[step]).await.error.is_some(), "{name}");
                    }
                }
                {
                    let desk = desk.lock().unwrap();
                    let pressed = desk.sent.iter().any(|op| op["type"] != "pointer_move_abs");
                    assert!(!pressed && desk.acted.is_empty(), "{:?}", desk.sent);
                }
                // an airport has terminals too
                desk.lock().unwrap().focus = Some(TERMINALS.len());
                assert_eq!(dispatch_ops(&shared, &[DiveInputOp::TypeText { text: "2".into() }]).await.err(), None);
            });
        }

        #[test]
        fn a_terminal_too_small_to_be_listed_gets_nothing_either() {
            let hidden = Widget { about: &[("tag", "textarea"), ("class", "xterm-helper-textarea")], ..widget("", ENTRY, "") };
            let desk = Desk { unlisted: Some(1), ..Desk::new(Some(1), vec![widget("Próximo", BUTTON, ""), hidden]) };
            on("a_terminal_too_small_to_be_listed_gets_nothing_either", desk, async |shared, desk| {
                for keys in [&["1"][..], &["Up"], &["Tab"], &["ctrl", "c"], &["Escape"]] {
                    let error = dispatch_ops(&shared, &[DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() }]).await.err();
                    assert_eq!(error.as_deref(), Some(TERMINAL_IN_PAGE), "{keys:?}");
                }
                assert!(dispatch_ops(&shared, &[DiveInputOp::TypeText { text: "ls".into() }]).await.is_err());
                assert!(desk.lock().unwrap().sent.is_empty());
                desk.lock().unwrap().focus = Some(0);
                assert_eq!(dispatch_ops(&shared, &[DiveInputOp::KeyCombo { keys: vec!["Tab".into()] }]).await.err(), None);
            });
        }

        #[test]
        fn not_to_know_is_no_proof_that_it_is_no_terminal() {
            let desk = Desk { paged: true, ..Desk::new(Some(0), vec![Widget { about: SILENT, ..widget("Mensagem", ENTRY, "") }]) };
            on("not_to_know_is_no_proof_that_it_is_no_terminal", desk, async |shared, desk| {
                let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                let click = DiveInputOp::PointerClick { x: Some(110.0), y: Some(115.0), button: DiveMouseButton::Left, count: 1 };
                let all = [click, DiveInputOp::TypeText { text: "ls".into() }, combo(&["1"]), combo(&["Tab"]), combo(&["ctrl", "c"])];
                for op in &all[1..] {
                    assert!(is_blind(dispatch_ops(&shared, std::slice::from_ref(op)).await.err()), "{op:?}");
                }
                assert!(desk.lock().unwrap().sent.is_empty());
                assert_eq!(dispatch_ops(&shared, &all[..1]).await.err(), None, "a click there runs nothing");
                later(&shared).await;
                // one yes is for that window and this request, and for no Enter
                yes_to_keys(&shared).await;
                assert_eq!(dispatch_ops(&shared, &all[1..2]).await.err(), None);
                assert_eq!(dispatch_ops(&shared, &all[2..3]).await.err(), None);
                assert!(dispatch_ops(&shared, &[combo(&["Return"])]).await.is_err());
                desk.lock().unwrap().front = "2";
                assert!(is_blind(dispatch_ops(&shared, &all[1..2]).await.err()), "another window");
                desk.lock().unwrap().front = "1";
                // a box for many lines, too narrow to read in, with nothing else to tell it by
                {
                    let mut desk = desk.lock().unwrap();
                    desk.widgets[0] = Widget { about: &[("tag", "textarea")], one_line: false, ..widget("Mensagem", ENTRY, "") };
                    desk.width = 20;
                }
                for op in &all {
                    assert_eq!(dispatch_ops(&shared, std::slice::from_ref(op)).await.err().as_deref(), Some(TERMINAL_IN_PAGE), "{op:?}");
                }
                assert_eq!(desk.lock().unwrap().widgets[0].text, "");
                shared.lock().await.turn_guard = TurnGuard::default();
                desk.lock().unwrap().width = 200;
                assert_eq!(dispatch_ops(&shared, &all[1..2]).await.err(), None);
                // outside a page an app that does not say so is an ordinary one
                {
                    let mut desk = desk.lock().unwrap();
                    desk.paged = false;
                    desk.widgets[0].about = SILENT;
                }
                assert_eq!(dispatch_ops(&shared, &all[1..2]).await.err(), None);
            });
        }

        #[test]
        fn what_stands_around_has_to_answer_too() {
            let widgets = vec![widget("Próximo", BUTTON, ""), widget("Mensagem", ENTRY, "")];
            let desk = Desk { paged: true, wrap: Some(&[("class", "box")]), ..Desk::new(Some(1), widgets) };
            on("what_stands_around_has_to_answer_too", desk, async |shared, desk| {
                let click = DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0), button: DiveMouseButton::Left, count: 1 };
                let text = DiveInputOp::TypeText { text: "a".into() };
                let set = |wrap| desk.lock().unwrap().wrap = Some(wrap);
                set(SILENT);
                assert!(is_blind(dispatch_ops(&shared, std::slice::from_ref(&text)).await.err()));
                set(&[("class", "terminal xterm")]);
                for op in [&text, &click] {
                    assert_eq!(dispatch_ops(&shared, std::slice::from_ref(op)).await.err().as_deref(), Some(TERMINAL_IN_PAGE), "{op:?}");
                }
                assert!(desk.lock().unwrap().sent.is_empty());
                // and a button that does not say what it is
                set(&[]);
                desk.lock().unwrap().widgets[0].about = SILENT;
                assert_eq!(dispatch_ops(&shared, std::slice::from_ref(&click)).await.err(), None);
                later(&shared).await;
                desk.lock().unwrap().focus = Some(1);
                // an ordinary page, where everything answers, is as free as ever
                desk.lock().unwrap().widgets[0].about = &[("tag", "button")];
                for op in [&text, &click] {
                    assert_eq!(dispatch_ops(&shared, std::slice::from_ref(op)).await.err(), None, "{op:?}");
                }
            });
        }

        #[test]
        fn a_browser_that_hides_a_page_gets_no_key_unasked() {
            // the last one is never listed, and never has the keyboard
            let desk = Desk { app: "firefox", unlisted: Some(1), ..Desk::new(Some(0), vec![widget("Próximo", BUTTON, ""), widget("", ENTRY, "")]) };
            on("a_browser_that_hides_a_page_gets_no_key_unasked", desk, async |shared, desk| {
                let keys = [&["Tab"][..], &["Escape"], &["ctrl", "c"], &["Page_Down"]].map(|keys| [DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() }]);
                desk.lock().unwrap().hides_pages = true;
                for ops in &keys {
                    assert!(is_blind(dispatch_ops(&shared, ops).await.err()), "{ops:?}");
                }
                desk.lock().unwrap().hides_pages = false;
                for ops in &keys {
                    desk.lock().unwrap().focus = Some(0);
                    assert_eq!(dispatch_ops(&shared, ops).await.err(), None, "{ops:?}");
                }
            });
        }

        #[test]
        fn what_is_no_field_can_be_a_terminal_too() {
            let rows = [("Próximo", BUTTON), ("Economia", LINK), ("Notícias", TAB), ("Documentos", ROW)];
            let widgets = rows.iter().map(|(name, role)| Widget { about: &[("class", "xterm-screen")], ..widget(name, *role, "") }).collect();
            on("what_is_no_field_can_be_a_terminal_too", Desk { paged: true, ..Desk::new(None, widgets) }, async |shared, desk| {
                for (row, (name, _)) in rows.iter().enumerate() {
                    shared.lock().await.asked = format!("clica em {name}");
                    let click = DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0 + 40.0 * row as f64), button: DiveMouseButton::Left, count: 1 };
                    assert_eq!(dispatch_ops(&shared, &[click]).await.err().as_deref(), Some(TERMINAL_IN_PAGE), "{name}");
                }
                assert!(desk.lock().unwrap().sent.is_empty());
            });
        }

        #[test]
        fn a_page_that_passes_for_the_browser_frees_nothing() {
            const MENU: u32 = 33;
            const COMBO: u32 = 11;
            let rows = [("Excluir conta", TAB), ("Relatórios", TAB), ("Pagar", MENU), ("Arquivo", MENU), ("Fonte", COMBO), ("Pesquisar ou digitar endereço", ENTRY)];
            let widgets = || rows.iter().map(|(name, role)| widget(name, *role, "")).collect::<Vec<_>>();
            let desk = Desk { paged: true, crossed: true, app: "google-chrome", ..Desk::new(None, widgets()) };
            on("a_page_that_passes_for_the_browser_frees_nothing", desk, async |shared, desk| {
                let click = |row: usize| [DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0 + 40.0 * row as f64), button: DiveMouseButton::Left, count: 1 }];
                let wm = fresh_wm(&shared).await;
                assert!(read_scene(&shared, &wm).await.elements.iter().all(|e| e.page.is_none()), "listed as parts of the window");
                shared.lock().await.asked = "vê a página".into();
                for (row, (name, _)) in rows.iter().enumerate().filter(|(row, _)| [0, 2].contains(row)) {
                    let error = dispatch_ops(&shared, &click(row)).await.err();
                    assert!(error.as_ref().is_some_and(|e| e.starts_with(ONLY_THE_USER)), "{name}: {error:?}");
                }
                desk.lock().unwrap().focus = Some(5);
                let enter = [DiveInputOp::KeyCombo { keys: vec!["Return".into()] }];
                desk.lock().unwrap().widgets[5].name = "Endereço";
                assert!(dispatch_ops(&shared, &enter).await.unwrap_err().starts_with(ONLY_THE_USER));
                assert!(desk.lock().unwrap().sent.is_empty());
                // what says nothing of the kind is an ordinary one
                for row in [1, 3, 4] {
                    assert_eq!(dispatch_ops(&shared, &click(row)).await.err(), None, "{}", rows[row].0);
                }
                later(&shared).await;
                // the same ones of the window itself
                {
                    let mut desk = desk.lock().unwrap();
                    desk.paged = false;
                    desk.crossed = false;
                }
                for row in [1, 3, 4] {
                    assert_eq!(dispatch_ops(&shared, &click(row)).await.err(), None, "{}", rows[row].0);
                }
                desk.lock().unwrap().focus = Some(5);
                assert_eq!(dispatch_ops(&shared, &enter).await.err(), None);
            });
        }

        #[test]
        fn lume_comp_gets_the_name_that_was_judged() {
            on("lume_comp_gets_the_name_that_was_judged", Desk::new(Some(0), vec![widget("Buscar", ENTRY, "teste")]), async |shared, desk| {
                for (keys, name) in [(&["lctrl", "a"][..], json!(["Control_L", "a"])), (&["Ctrl+A"], json!(["Control_L", "a"])), (&["control_l", "A"], json!(["Control_L", "a"])), (&["enter"], json!(["Return"])), (&["pgdn"], json!(["Page_Down"]))] {
                    let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                    assert_eq!(dispatch_ops(&shared, &[op]).await.err(), None, "{keys:?}");
                    assert_eq!(desk.lock().unwrap().sent.last().unwrap()["keys"], name);
                }
            });
            for keys in [&["lctrl", "s"][..], &["Control_L"], &["option"], &["Ctrl+S"], &["shift", "a"], &["rshift"], &["command"]] {
                assert!(shortcut(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>()).is_some(), "{keys:?}");
            }
            for key in ["a", "A", "7", "+", "?", "Enter", "KP_Enter", "Tab", "pgdn"] {
                assert_eq!(shortcut(&[key.into()]), None, "{key}");
            }
        }

        #[test]
        fn a_line_is_broken_without_an_enter_and_not_where_that_runs_code() {
            let desk = Desk { paged: true, ..Desk::new(Some(0), vec![Widget { one_line: false, ..widget("Mensagem", ENTRY, "") }]) };
            on("a_line_is_broken_without_an_enter_and_not_where_that_runs_code", desk, async |shared, desk| {
                let step = || json!({ "type": "type_text", "target": "Mensagem", "text": "oi\n\ntudo bem" });
                let report = run(&shared, &[step()]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                {
                    let desk = desk.lock().unwrap();
                    assert_eq!((desk.widgets[0].text.as_str(), desk.acted.len()), ("oi\n\ntudo bem", 0), "nothing was sent");
                    assert!(desk.sent.iter().all(|op| !op["text"].as_str().is_some_and(|t| t.contains('\n')) && op["keys"] != json!(["Return"])));
                }
                // in the cell of a notebook the same keys run it
                desk.lock().unwrap().widgets[0] = Widget { one_line: false, about: &[("class", "cm-content")], ..widget("Mensagem", ENTRY, "") };
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[step()]).await.error.as_deref(), Some(NO_LINE_BREAK));
                let breaks = DiveInputOp::KeyCombo { keys: vec!["shift".into(), "Return".into()] };
                assert_eq!(dispatch_ops(&shared, &[breaks]).await.err().as_deref(), Some(NO_LINE_BREAK));
                assert_eq!(desk.lock().unwrap().widgets[0].text, "");
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[json!({ "type": "type_text", "target": "Mensagem", "text": "oi, tudo bem" })]).await.error, None);
                assert_eq!(desk.lock().unwrap().widgets[0].text, "oi, tudo bem");
            });
        }

        #[test]
        fn a_harmless_button_is_read_with_what_stands_around_it() {
            let desk = Desk::new(None, vec![widget("", PARAGRAPH, "Seu rascunho está pronto."), widget("Próximo", BUTTON, "")]);
            on("a_harmless_button_is_read_with_what_stands_around_it", desk, async |shared, desk| {
                let click = || json!({ "type": "click", "target": "Próximo" });
                assert_eq!(run(&shared, &[click()]).await.error, None);
                desk.lock().unwrap().widgets[0].text = "A pasta será excluída permanentemente.".into();
                shared.lock().await.turn_guard = TurnGuard::default();
                assert!(run(&shared, &[click()]).await.error.unwrap().starts_with(ONLY_THE_USER));
                assert_eq!(desk.lock().unwrap().acted, ["clicked Próximo"]);
            });
        }

        #[test]
        fn a_drawing_is_clicked_unless_it_is_said_to_erase() {
            let desk = Desk::new(None, vec![widget("Início", BUTTON, ""), widget("", CANVAS, ""), widget("", PARAGRAPH, "texto")]);
            on("a_drawing_is_clicked_unless_it_is_said_to_erase", desk, async |shared, desk| {
                shared.lock().await.asked = "joga essa partida".into();
                for step in [click_at(1), says_at(1, "the magenta block"), click_at(2), click_at(0)] {
                    shared.lock().await.agent_guard = TurnGuard::for_agent();
                    later(&shared).await;
                    assert_eq!(run_at(&shared, &[step.clone()]).await.error, None, "{step}");
                }
                let sent = desk.lock().unwrap().acted.len();
                for said in ["Excluir a partida", "botão de comprar moedas"] {
                    shared.lock().await.agent_guard = TurnGuard::for_agent();
                    later(&shared).await;
                    assert!(run_at(&shared, &[says_at(1, said)]).await.error.unwrap().starts_with(ONLY_THE_USER), "{said}");
                }
                assert_eq!(desk.lock().unwrap().acted.len(), sent);
                shared.lock().await.agent_guard = TurnGuard::for_agent();
                shared.lock().await.asked = "exclui a partida".into();
                assert_eq!(run_at(&shared, &[says_at(1, "Excluir a partida")]).await.error, None);
            });
        }

        #[test]
        fn an_app_without_a_tree_is_clicked_and_gets_text_after_one_yes() {
            let mut game = Desk::new(None, vec![]);
            game.tree = Tree::None;
            on("an_app_without_a_tree_is_clicked_and_gets_text_after_one_yes", game, async |shared, desk| {
                assert!(is_blind(run(&shared, &[types("oi")]).await.error));
                assert_eq!(run(&shared, &[sends("oi")]).await.error.as_deref(), Some(CANNOT_CHECK));
                assert_eq!(run(&shared, &[key("Return")]).await.error.as_deref(), Some(NO_TREE));
                assert!(desk.lock().unwrap().sent.is_empty());
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[key("Down"), key("7")]).await.error, None, "a game");
                assert_eq!(run_at(&shared, &[click_at(0)]).await.error, None);
                later(&shared).await;
                assert_eq!(run_at(&shared, &[says_at(1, "the red block")]).await.error, None);
                let sent = desk.lock().unwrap().sent.iter().filter(|op| op["type"] == "pointer_click").count();
                for asked in ["organiza essa pasta", "abre a lixeira", ""] {
                    shared.lock().await.asked = asked.into();
                    for said in ["Apagar tudo", "Mover para a Lixeira", "Excluir", "Excluir arquivo", "Esvaziar Lixeira", "Move to Trash"] {
                        shared.lock().await.agent_guard = TurnGuard::for_agent();
                        later(&shared).await;
                        let error = run_at(&shared, &[says_at(2, said)]).await.error.unwrap_or_default();
                        assert!(error.starts_with(ONLY_THE_USER) && error.contains("erases"), "{asked:?} {said}: {error}");
                    }
                }
                assert_eq!(desk.lock().unwrap().sent.iter().filter(|op| op["type"] == "pointer_click").count(), sent);
                yes_to_keys(&shared).await;
                let report = run(&shared, &[types("oi\ntudo bem")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Unchecked][..]));
                assert_eq!(desk.lock().unwrap().texts(), 2, "a line each");
                assert_eq!(run(&shared, &[key("Return")]).await.error.as_deref(), Some(NO_TREE), "the yes is for text");
                let enter = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
                assert!(dispatch_ops(&shared, &[enter]).await.is_err());
                for keys in [&["ctrl", "Return"][..], &["ctrl", "w"], &["Delete"]] {
                    let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                    assert!(dispatch_ops(&shared, &[op]).await.is_err(), "{keys:?}");
                }
            });
        }

        #[test]
        fn a_program_of_lumeos_goes_by_its_own_rule() {
            let mut files = Desk::new(None, vec![]);
            files.tree = Tree::None;
            on("a_program_of_lumeos_goes_by_its_own_rule", files, async |shared, desk| {
                let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                // a name for a file, with nothing between its keys
                let rename = [combo(&["F2"]), DiveInputOp::TypeText { text: "notas.txt".into() }, combo(&["Return"])];
                let rule = |verdict| *APP_RULE.lock().unwrap() = verdict;
                assert!(dispatch_ops(&shared, &rename).await.is_err(), "no rule of its own");
                rule(Some(Verdict::Ask(Kind::Erase)));
                assert!(dispatch_ops(&shared, &rename).await.unwrap_err().contains("erases something"));
                rule(Some(Verdict::Never("a file of settings")));
                for op in [combo(&["Tab"]), combo(&["ctrl", "s"]), DiveInputOp::TypeText { text: "a".into() }] {
                    assert!(dispatch_ops(&shared, &[op]).await.unwrap_err().contains("a file of settings"));
                }
                rule(Some(Verdict::Free));
                assert!(desk.lock().unwrap().sent.is_empty());
                let elsewhere = Meant { window: Some("2".into()), ..Meant::default() };
                assert_eq!(meaning(elsewhere, dispatch_ops(&shared, &rename)).await, Err(ANOTHER_WINDOW.to_string()));
                let twice = DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0), button: DiveMouseButton::Middle, count: 1 };
                assert!(dispatch_ops(&shared, &[twice]).await.is_err(), "what holds for every window");
                assert_eq!(dispatch_ops(&shared, &rename).await.err(), None);
                assert_eq!(desk.lock().unwrap().sent.len(), 3);
                shared.lock().await.config.enabled = false;
                assert_eq!(dispatch_ops(&shared, &rename).await, Err(DIVE_OFF.to_string()));
            });
        }

        /// The apps of LumeOS as they run: from `~/.local/bin`, without a tree, through the whole gate.
        #[test]
        fn files_the_editor_and_settings_go_by_their_rules_through_the_gate() {
            use std::os::unix::fs::PermissionsExt;
            let mut app = Desk::new(None, vec![]);
            app.tree = Tree::None;
            on("files_the_editor_and_settings_go_by_their_rules_through_the_gate", app, async |shared, desk| {
                let home = std::fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap();
                let bin = home.join(".local/bin");
                std::fs::create_dir_all(&bin).unwrap();
                for dir in [&home, &home.join(".local"), &bin] {
                    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
                }
                let open = async |name: &str, title: &'static str, asked: &str| {
                    let path = bin.join(name);
                    if !path.exists() {
                        std::fs::copy(std::fs::canonicalize("/usr/bin/cat").unwrap(), &path).unwrap();
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
                    }
                    let app = crate::daemon::tests::start(&path, &[]);
                    PROGRAM.store(app.id(), std::sync::atomic::Ordering::Release);
                    let mut st = shared.lock().await;
                    (st.asked, st.last_press) = (asked.into(), None);
                    (st.turn_guard, st.agent_guard) = (TurnGuard::default(), TurnGuard::for_agent());
                    let mut desk = desk.lock().unwrap();
                    desk.title = title;
                    desk.sent.clear();
                    st.wm_state = desk.windows();
                    app
                };
                let combo = |keys: &str| DiveInputOp::KeyCombo { keys: vec![keys.into()] };
                let text = |text: &str| DiveInputOp::TypeText { text: text.into() };
                let sent = || desk.lock().unwrap().sent.len();
                let refused = async |ops: &[DiveInputOp]| {
                    let before = sent();
                    let why = dispatch_ops(&shared, ops).await.unwrap_err();
                    assert_eq!(sent(), before, "{ops:?}");
                    why
                };

                let mut files = open("lume-files", "Downloads", "renomeia para Viagem").await;
                for ops in [&[combo("Return")][..], &[combo("space")]] {
                    assert!(refused(ops).await.contains("Diga o nome"), "{ops:?}");
                }
                let twice = DiveInputOp::PointerClick { x: Some(150.0), y: Some(115.0), button: DiveMouseButton::Left, count: 2 };
                assert!(refused(&[twice]).await.contains("Diga o nome"));
                assert!(refused(&[text("dive.json")]).await.contains("its own settings"));
                // a click: nobody said what it does, it says that it erases, it is on a folder
                for (step, why) in [(click_at(1), OTHER), (says_at(1, "Opções"), OTHER), (says_at(1, "Excluir arquivo"), "erases")] {
                    let error = run_at(&shared, &[step.clone()]).await.error.unwrap_or_default();
                    assert!(error.starts_with(ONLY_THE_USER) && error.contains(why), "{step}: {error}");
                    shared.lock().await.agent_guard = TurnGuard::for_agent();
                }
                assert_eq!(sent(), 0);
                assert_eq!(run_at(&shared, &[says_at(1, "a pasta Fotos")]).await.error, None);
                assert_eq!(sent(), 2, "the pointer goes there and presses");
                assert_eq!(dispatch_ops(&shared, &[combo("F2"), text("Viagem"), combo("Return")]).await.err(), None);
                assert_eq!(sent(), 5);
                // the name of the window is nothing, the program is all
                PROGRAM.store(crate::daemon::tests::installed_app(), std::sync::atomic::Ordering::Release);
                assert!(!refused(&[combo("Return")]).await.contains("Diga o nome"));
                let _ = (files.kill(), files.wait());

                let mut editor = open("lume-edit", "notas.txt", "escreve oi e salva").await;
                assert_eq!(run(&shared, &[types("oi")]).await.error, None);
                assert_eq!(dispatch_ops(&shared, &[combo("ctrl+s")]).await.err(), None);
                assert_eq!(sent(), 2);
                let _ = (editor.kill(), editor.wait());
                let mut editor = open("lume-edit", ".zshrc", "escreve oi e salva").await;
                assert!(refused(&[combo("ctrl+s")]).await.starts_with(ONLY_THE_USER));
                let _ = (editor.kill(), editor.wait());

                // the shortcuts of the others, as steps of a model
                for (name, title, keys) in [("lume-player", "a.mp4", ["alt", "Return"]), ("lume-player", "a.mp4", ["ctrl", "o"]), ("lume-calc", "Calculator", ["ctrl", "z"])] {
                    let mut app = open(name, title, "faz isso").await;
                    assert_eq!(run(&shared, &[json!({ "type": "key", "keys": keys })]).await.error, None, "{name} {keys:?}");
                    assert_eq!(sent(), 1, "{name} {keys:?}");
                    let _ = (app.kill(), app.wait());
                }

                let mut viewer = open("lume-viewer", "praia.jpg", "gira a foto").await;
                shared.lock().await.asked_with = "praia.jpg".into();
                assert_eq!(run(&shared, &[json!({ "type": "key", "keys": ["ctrl", "r"] })]).await.error, None);
                assert_eq!(dispatch_ops(&shared, &[combo("Right")]).await.err(), None);
                assert_eq!(sent(), 2);
                let why = refused(&[combo("Delete")]).await;
                assert!(why.starts_with(ONLY_THE_USER) && why.contains("erases"), "{why}");
                assert!(run_at(&shared, &[says_at(1, "Set as Wallpaper")]).await.error.unwrap().contains("Abra o menu"));
                assert_eq!(sent(), 2);
                shared.lock().await.asked = "apaga essa foto".into();
                assert_eq!(dispatch_ops(&shared, &[combo("Delete")]).await.err(), None);
                assert_eq!(sent(), 3);
                assert!(refused(&[combo("Delete")]).await.contains("erases"), "one request, one picture");
                // another picture came after the request: nothing goes out
                let _ = (viewer.kill(), viewer.wait());
                let mut viewer = open("lume-viewer", "gato.jpg", "apaga essa foto").await;
                shared.lock().await.typed = crate::lumeos_apps::Typed::default();
                assert!(refused(&[combo("Delete")]).await.contains("erases"));
                // and after the last look, right before it is sent
                shared.lock().await.asked_with = "gato.jpg".into();
                let ops = [combo("Delete")];
                let seen = gate(&shared, &ops, false).await.unwrap();
                assert!(Brake::admit(&shared, &Action::Seen(&ops, &seen, None)).await.is_ok());
                shared.lock().await.wm_state.windows.iter_mut().for_each(|w| w.title = "praia.jpg".into());
                assert!(Brake::admit(&shared, &Action::Seen(&ops, &seen, None)).await.unwrap_err().contains("another picture"));
                // the title comes a moment after the key that brought the picture
                desk.lock().unwrap().title = "gato.jpg";
                assert_eq!(dispatch_ops(&shared, &[combo("Left")]).await.err(), None);
                let next = async {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    desk.lock().unwrap().title = "praia.jpg";
                };
                let (late, ()) = tokio::join!(dispatch_ops(&shared, &ops), next);
                assert!(late.unwrap_err().contains("erases"));
                assert_eq!(sent(), 1);
                let _ = (viewer.kill(), viewer.wait());

                // the shortcuts of the editor, also as a step of the model, which has no others
                let step = |keys: &[&str]| json!({ "type": "key", "keys": keys });
                let mut editor = open("lume-edit", "notas.txt", "vai para o fim e seleciona tudo").await;
                for keys in [&["ctrl", "End"][..], &["ctrl", "Home"], &["ctrl", "a"], &["ctrl", "shift", "End"]] {
                    let before = sent();
                    let op = DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                    assert_eq!(dispatch_ops(&shared, &[op]).await.err(), None, "{keys:?}");
                    shared.lock().await.turn_guard = TurnGuard::default();
                    assert_eq!(run(&shared, &[step(keys)]).await.error, None, "{keys:?}");
                    assert_eq!(sent(), before + 2, "{keys:?}");
                }
                assert!(run(&shared, &[step(&["ctrl", "s"])]).await.error.unwrap().starts_with(ONLY_THE_USER), "nobody asked to save");
                shared.lock().await.asked = "salva".into();
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[step(&["ctrl", "s"])]).await.error, None);
                assert!(run(&shared, &[step(&["ctrl", "Tab"])]).await.error.is_some());
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[key("Return")]).await.error, None);
                assert_eq!(run(&shared, &[types("oi\ntudo bem")]).await.error, None, "lines");
                let _ = (editor.kill(), editor.wait());
                let mut files = open("lume-files", "Downloads", "cria uma pasta nova").await;
                assert_eq!(run(&shared, &[step(&["ctrl", "shift", "n"])]).await.error, None);
                assert!(run(&shared, &[key("Return")]).await.error.unwrap().contains("Enter would give a name"));
                assert_eq!(sent(), 1);
                // a rename in three steps, and what only looks: neither is about opening something
                shared.lock().await.asked = "renomeia para Viagem".into();
                shared.lock().await.turn_guard = TurnGuard::default();
                shared.lock().await.name_asked = Default::default();
                let before = sent();
                assert_eq!(run(&shared, &[step(&["F2"]), types("Viagem"), key("Return")]).await.error, None);
                assert_eq!(sent(), before + 3);
                for keys in [&["ctrl", "2"][..], &["ctrl", "plus"], &["ctrl", "z"]] {
                    shared.lock().await.turn_guard = TurnGuard::default();
                    assert_eq!(run(&shared, &[step(keys)]).await.error, None, "{keys:?}");
                }
                assert!(shared.lock().await.name_asked.take(Instant::now()).is_none(), "nobody asked for a name to open");
                // the last tab takes the window with it
                for (asked, goes) in [("renomeia para Viagem", false), ("fecha a aba", true)] {
                    shared.lock().await.asked = asked.into();
                    shared.lock().await.turn_guard = TurnGuard::default();
                    let before = sent();
                    let error = run(&shared, &[step(&["ctrl", "w"])]).await.error;
                    assert_eq!((error.is_none(), sent()), (goes, before + usize::from(goes)), "{asked}: {error:?}");
                    assert!(error.is_none_or(|why| why.starts_with(ONLY_THE_USER) && why.contains("closes")), "{asked}");
                }
                desk.lock().unwrap().sent.truncate(1);
                // and whole, in the three steps of a model: the second Enter opens nothing
                shared.lock().await.asked = "cria a pasta Viagem".into();
                shared.lock().await.turn_guard = TurnGuard::default();
                let report = run(&shared, &[step(&["ctrl", "shift", "n"]), types("Viagem"), key("Return")]).await;
                assert_eq!((report.error, sent()), (None, 4));
                assert!(report.done.last().unwrap().contains("could not confirm"), "no folder was made here: {:?}", report.done);
                // a folder that is known: Files made it a moment ago, and it gets its name
                let downloads = home.join("Downloads");
                std::fs::create_dir_all(downloads.join("Untitled Folder")).unwrap();
                let make = [step(&["ctrl", "shift", "n"]), types("Viagem"), key("Return")];
                shared.lock().await.turn_guard = TurnGuard::default();
                let before = sent();
                // Files gives the name when Enter comes
                let names_it = async {
                    while sent() < before + 3 {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    std::fs::rename(downloads.join("Untitled Folder"), downloads.join("Viagem")).unwrap();
                };
                let named = async { tokio::time::timeout(Duration::from_secs(20), names_it).await.unwrap() };
                let (report, ()) = tokio::join!(run(&shared, &make), named);
                assert_eq!((report.error, sent()), (None, before + 3));
                assert!(downloads.join("Viagem").is_dir() && report.done.last().unwrap().contains("the folder is there now"), "{:?}", report.done);
                // the name is taken: no Enter
                std::fs::create_dir_all(downloads.join("Untitled Folder")).unwrap();
                shared.lock().await.turn_guard = TurnGuard::default();
                let before = sent();
                assert!(run(&shared, &make).await.error.unwrap().contains("Já existe"));
                assert_eq!(sent(), before + 2);
                std::fs::remove_dir_all(&downloads).unwrap();
                // a stop cuts the wait for the field, and the name does not go out
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[step(&["ctrl", "shift", "n"])]).await.error, None);
                let (before, began) = (sent(), Instant::now());
                let stop = async {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
                };
                let name = [text("Viagem")];
                let look = async { (dispatch_ops(&shared, &name).await.err(), began.elapsed()) };
                let ((why, took), ()) = tokio::join!(look, stop);
                assert_eq!((why.as_deref(), sent()), (Some(STOPPED), before));
                assert!(took >= Duration::from_millis(90) && took < Duration::from_millis(400), "{took:?}");
                // the same as a step of the model, which does not wait for the screen after a stop
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[step(&["ctrl", "shift", "n"])]).await.error, None);
                shared.lock().await.turn_guard = TurnGuard::default();
                let before = sent();
                let stop = async {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
                    Instant::now()
                };
                let steps = [types("Viagem")];
                let look = async { (run(&shared, &steps).await.error, Instant::now()) };
                let ((why, ended), stopped) = tokio::join!(look, stop);
                assert!(why.is_some_and(|why| why.contains("stopped") || why.contains(STOPPED)) && sent() == before);
                assert!(ended.duration_since(stopped) < Duration::from_millis(300), "{:?}", ended.duration_since(stopped));
                shared.lock().await.turn_guard = TurnGuard::default();
                assert!(run(&shared, &[key("Return")]).await.error.unwrap().contains("Diga o nome"));
                for (between, goes) in [(says_at(1, "a pasta Fotos"), 2), (key("Down"), 1)] {
                    let before = sent();
                    shared.lock().await.agent_guard = TurnGuard::for_agent();
                    later(&shared).await;
                    let steps = [step(&["ctrl", "shift", "n"]), types("Viagem"), between, key("Return")];
                    assert!(run_at(&shared, &steps).await.error.unwrap().contains("Diga o nome"));
                    assert_eq!(sent(), before + 2 + goes);
                }
                let before = sent();
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[step(&["ctrl", "shift", "n"]), types("Viagem")]).await.error, None);
                // the folder is of this task, and of Files
                let task = task_gen(&shared).await;
                let of = async |task| crate::named::NewFolder::of(&shared, task).await.is_some();
                assert_eq!((of(task).await, of(task + 1).await), (true, false));
                let files_runs = { shared.lock().await.wm_state.windows[0].pid };
                shared.lock().await.wm_state.windows[0].pid = crate::daemon::tests::installed_app();
                assert!(!of(task).await, "another program is in front");
                shared.lock().await.wm_state.windows[0].pid = files_runs;
                for front in ["2", "1"] {
                    desk.lock().unwrap().front = front;
                    fresh_wm(&shared).await;
                }
                shared.lock().await.turn_guard = TurnGuard::default();
                assert!(run(&shared, &[key("Return")]).await.error.unwrap().contains("Diga o nome"), "another window came");
                assert_eq!(sent(), before + 2);
                let _ = (files.kill(), files.wait());
                // the same keys to another program without a tree, and to a terminal of LumeOS
                let mut other = open("jogo", "notas.txt", "salva").await;
                shared.lock().await.wm_state.windows[0].pid = crate::daemon::tests::installed_app();
                PROGRAM.store(crate::daemon::tests::installed_app(), std::sync::atomic::Ordering::Release);
                for keys in [&["ctrl", "End"][..], &["ctrl", "a"], &["ctrl", "s"], &["ctrl", "shift", "n"]] {
                    assert!(run(&shared, &[step(keys)]).await.error.unwrap().contains("shortcuts are off"), "{keys:?}");
                }
                let _ = (other.kill(), other.wait());
                let mut term = open("lume-term", "notas.txt", "salva").await;
                for keys in [&["ctrl", "End"][..], &["ctrl", "s"], &["Return"]] {
                    assert!(run(&shared, &[step(keys)]).await.error.is_some(), "{keys:?}");
                }
                assert_eq!(sent(), 0);
                let _ = (term.kill(), term.wait());

                let mut settings = open("lume-settings", "Settings", "muda o tema").await;
                for op in [text("sh"), combo("ctrl+v"), combo("s")] {
                    assert!(refused(&[op]).await.starts_with(ONLY_THE_USER));
                }
                assert_eq!(run_at(&shared, &[says_at(1, "Dark")]).await.error, None);
                let _ = (settings.kill(), settings.wait());

                let mut calc = open("lume-calc", "Calculator", "quanto é 2+2").await;
                assert_eq!(dispatch_ops(&shared, &[text("2+2")]).await.err(), None);
                assert_eq!(dispatch_ops(&shared, &[combo("Return")]).await.err(), None);
                let _ = (calc.kill(), calc.wait());
            });
        }

        #[test]
        fn an_app_that_does_not_answer_is_not_one_without_a_tree() {
            let mut desk = Desk::new(Some(0), page());
            desk.tree = Tree::Mute;
            on("an_app_that_does_not_answer_is_not_one_without_a_tree", desk, async |shared, desk| {
                assert!(is_blind(run(&shared, &[types("oi")]).await.error));
                assert_eq!(run(&shared, &[key("Return")]).await.error.as_deref(), Some(FOCUS_UNKNOWN));
                assert!(is_blind(dispatch_ops(&shared, &[DiveInputOp::KeyCombo { keys: vec!["Down".into()] }]).await.err()), "it has fields");
                assert!(desk.lock().unwrap().sent.is_empty());
            });
        }

        #[test]
        fn shortcuts_of_the_user_go_on_and_those_of_a_model_do_not_close() {
            on("shortcuts_of_the_user_go_on_and_those_of_a_model_do_not_close", Desk::new(None, page()), async |shared, desk| {
                let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() };
                for (keys, why) in [
                    // nobody is there to be asked
                    (&["ctrl", "w"][..], "closes something"),
                    (&["alt", "F4"], "closes something"),
                    (&["super", "l"], NOT_THIS_SHORTCUT),
                    (&["ctrl", "Return"], ONLY_THE_USER),
                    // nobody knows what the clipboard holds
                    (&["ctrl", "v"], NOT_THIS_SHORTCUT),
                    (&["ctrl", "shift", "v"], NOT_THIS_SHORTCUT),
                    (&["shift", "Insert"], NOT_THIS_SHORTCUT),
                    (&["ctrl", "s"], NOT_THIS_SHORTCUT),
                    (&["ctrl", "o"], NOT_THIS_SHORTCUT),
                    (&["shift", "Delete"], ACTS_ON_SELECTION),
                    (&["Delete"], ACTS_ON_SELECTION),
                ] {
                    let error = dispatch_ops(&shared, &[combo(keys)]).await.unwrap_err();
                    assert!(error.contains(why), "{keys:?} {error}");
                }
                for sym in ["ctrl", "Return"] {
                    let held = DiveInputOp::KeySym { keysym: sym.into(), pressed: true };
                    assert!(dispatch_ops(&shared, &[held]).await.unwrap_err().contains("never goes down"), "{sym}");
                }
                assert!(desk.lock().unwrap().sent.is_empty());
                for keys in [["ctrl", "t"], ["ctrl", "w"], ["ctrl", "r"], ["ctrl", "c"], ["ctrl", "z"], ["alt", "Left"]] {
                    said_by_user(dispatch_ops(&shared, &[combo(&keys)])).await.unwrap();
                }
                // in a field, "cola" said by the user pastes; a model does not, nor does it go into a password
                desk.lock().unwrap().focus = Some(1);
                let paste = || combo(&["ctrl", "v"]);
                assert_eq!(dispatch_ops(&shared, &[paste()]).await, Err(NOT_THIS_SHORTCUT.to_string()));
                assert_eq!(said_by_user(dispatch_ops(&shared, &[paste()])).await.err(), None);
                let sent = desk.lock().unwrap().sent.len();
                desk.lock().unwrap().widgets[1] = widget("Senha", PASSWORD, "");
                assert!(said_by_user(dispatch_ops(&shared, &[paste()])).await.unwrap_err().contains("typing a password"));
                assert_eq!(desk.lock().unwrap().sent.len(), sent);
                desk.lock().unwrap().widgets[1] = widget("Buscar nota", ENTRY, "");
                // what shows that it is not saved is not closed by a word about something else
                let close = async || {
                    let ops = [combo(&["ctrl", "w"])];
                    said_by_user(dispatch_ops(&shared, &ops)).await
                };
                desk.lock().unwrap().title = "*ata.md - Editor";
                shared.lock().await.asked = "fecha a aba".into();
                assert!(close().await.unwrap_err().contains("closes something"));
                shared.lock().await.asked = "fecha a aba sem salvar".into();
                assert_eq!(close().await.err(), None);
                desk.lock().unwrap().title = "Cadastro";
                shared.lock().await.asked = "fecha a aba".into();
                assert_eq!(close().await.err(), None);
                // a click that moves the focus, and text on its way to who knows where
                let there = DiveInputOp::PointerClick { x: Some(150.0), y: Some(155.0), button: DiveMouseButton::Left, count: 1 };
                let blind = dispatch_ops(&shared, &[there, DiveInputOp::TypeText { text: "oi".into() }]).await;
                assert_eq!(blind, Err(FOCUS_MAY_MOVE.to_string()));
            });
        }

        #[test]
        fn a_key_forgets_the_clicked_field() {
            let fields = vec![widget("Nome", ENTRY, ""), widget("Cidade", ENTRY, "")];
            on("a_key_forgets_the_clicked_field", Desk::new(None, fields), async |shared, desk| {
                let name = json!({ "type": "type_text", "target": "Nome", "text": "Ana Silva" });
                let report = run(&shared, &[name, key("Tab"), types("Recife")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked; 2][..]));
                let click = json!({ "type": "click", "target": "Nome" });
                let report = run(&shared, &[click, key("Tab"), types("Olinda")]).await;
                assert_eq!(report.error, None);
                let desk = desk.lock().unwrap();
                assert_eq!((desk.widgets[0].text.as_str(), desk.widgets[1].text.as_str()), ("Ana Silva", "Olinda"));
                assert_eq!(desk.texts(), 3);
            });
        }

        #[test]
        fn a_field_of_another_window_is_forgotten() {
            on("a_field_of_another_window_is_forgotten", Desk::new(None, page()), async |shared, _| {
                let scene = scene_now(&shared).await;
                let field = scene.elements.iter().find(|e| e.is_editable()).unwrap().clone();
                let aimed = || Some(Aimed { point: (0.0, 0.0), element: Some(field.clone()), method: String::new(), hit_test: "pass" });
                assert!(clicked_field(&shared, aimed()).await.is_some());
                {
                    let mut st = shared.lock().await;
                    (st.comp, st.wm_state) = (LumeCompBackend::with_socket("/nonexistent"), windows("2", "org.example.form"));
                }
                assert!(clicked_field(&shared, aimed()).await.is_none());
            });
        }

        #[test]
        fn a_focus_that_jumps_is_not_typed_over() {
            let mut desk = Desk::new(None, vec![widget("Busca", ENTRY, ""), widget("Notas", ENTRY, "não apagar")]);
            desk.reacts = |desk| desk.focus = Some(1);
            on("a_focus_that_jumps_is_not_typed_over", desk, async |shared, desk| {
                crate::trace::init();
                let step = json!({ "type": "type_text", "target": "Busca", "text": "zqxmarca" });
                let report = run(&shared, &[step]).await;
                let error = report.error.unwrap();
                assert!(error.contains("lost the keyboard") && !error.contains("zqx"), "{error}");
                assert_eq!(report.typed, [Typed::Different]);
                {
                    let desk = desk.lock().unwrap();
                    assert!(desk.widgets[1].text.starts_with("não apagar"), "{}", desk.widgets[1].text);
                    assert_eq!(desk.texts(), 1);
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                let mut traced = String::new();
                for file in std::fs::read_dir(crate::trace::trace_dir()).unwrap().flatten() {
                    traced += &std::fs::read_to_string(file.path()).unwrap_or_default();
                }
                assert!(traced.contains("text.checked") && !traced.contains("zqx") && !traced.contains("não apagar"));
            });
        }

        #[test]
        fn a_focus_that_leaves_before_enter_keeps_enter_back() {
            let mut desk = Desk::new(Some(1), page());
            desk.reacts = |desk| {
                if desk.widgets[1].text == "teste" {
                    desk.focus = Some(0);
                }
            };
            on("a_focus_that_leaves_before_enter_keeps_enter_back", desk, async |shared, desk| {
                let report = run(&shared, &[sends("teste")]).await;
                assert!(report.error.unwrap().contains("Enter was not pressed"));
                assert_eq!(report.typed, [Typed::Checked]);
                assert!(desk.lock().unwrap().acted.is_empty());
            });
        }

        #[test]
        fn a_slow_field_is_waited_for_and_not_typed_twice() {
            let mut desk = Desk::new(None, vec![widget("Código", ENTRY, "")]);
            desk.pace = Duration::from_millis(35);
            on("a_slow_field_is_waited_for_and_not_typed_twice", desk, async |shared, desk| {
                let step = json!({ "type": "type_text", "target": "Código", "text": "PEDIDO-2026-AB1234-XYZ99" });
                let report = run(&shared, &[step]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.widgets[0].text.as_str()), (1, "PEDIDO-2026-AB1234-XYZ99"));
            });
        }

        #[test]
        fn a_long_text_on_a_slow_page_is_waited_for() {
            let mut desk = Desk::new(Some(0), vec![widget("Recado", ENTRY, "")]);
            desk.pace = Duration::from_millis(6);
            on("a_long_text_on_a_slow_page_is_waited_for", desk, async |shared, desk| {
                let text = "bom dia ".repeat(400) + "fim";
                let started = Instant::now();
                let report = run(&shared, &[types(&text)]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                assert!(started.elapsed() > TEXT_MOST, "it took longer than a short one may");
                let desk = desk.lock().unwrap();
                assert!((desk.texts(), &desk.widgets[0].text) == (1, &text));
            });
        }

        #[test]
        fn a_text_that_stops_half_way_is_not_typed_again() {
            let mut desk = Desk::new(Some(0), vec![widget("Buscar", ENTRY, "")]);
            desk.pace = Duration::from_millis(20);
            desk.reacts = |desk| {
                desk.widgets[0].text = desk.widgets[0].text.to_uppercase();
                if desk.widgets[0].text == "UM TEXTO" {
                    desk.queue.clear();
                }
            };
            on("a_text_that_stops_half_way_is_not_typed_again", desk, async |shared, desk| {
                let report = run(&shared, &[sends("um texto comprido")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (Some(CHECK_BEFORE_ENTER), &[Typed::Unchecked][..]));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.widgets[0].text.as_str(), desk.acted.len()), (1, "UM TEXTO", 0));
            });
        }

        #[test]
        fn a_page_that_rewrites_the_text_while_it_comes_is_waited_for() {
            let mut desk = Desk::new(Some(0), vec![widget("Buscar", ENTRY, "")]);
            // slower than a field that stands still may be
            desk.pace = TEXT_QUIET + Duration::from_millis(200);
            desk.reacts = |desk| desk.widgets[0].text = desk.widgets[0].text.to_uppercase();
            on("a_page_that_rewrites_the_text_while_it_comes_is_waited_for", desk, async |shared, desk| {
                let report = run(&shared, &[types("vento sul")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.widgets[0].text.as_str()), (1, "VENTO SUL"));
            });
        }

        #[test]
        fn the_end_of_a_text_tells_that_nothing_more_comes() {
            let ended = |shown, before, wanted| has_end_of(shown, Some(before), wanted);
            assert!(ended("velhoa novo", "velho", "novo") && ended("BOM DIA, ANA", "", "bom dia ana") && ended("bo dia ana", "", "bom dia ana"));
            assert!(!ended("bom d", "", "bom dia ana") && !ended("BOM-D", "", "bom dia ana"));
            // it was there before, or it is in the text twice
            assert!(!ended("novo", "novo", "novo") && !ended("xha ha ha", "", "ha ha ha ha ha ha"));
            assert!(ended("🙂", "", "🙂") && !ended("", "", "🙂"));
        }

        #[test]
        fn a_text_that_came_out_wrong_is_typed_again_once() {
            let mut desk = Desk::new(None, vec![widget("Código", ENTRY, "velho")]);
            desk.loses_ctrl = 1;
            on("a_text_that_came_out_wrong_is_typed_again_once", desk, async |shared, desk| {
                let step = json!({ "type": "type_text", "target": "Código", "text": "novo" });
                let report = run(&shared, &[step]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.widgets[0].text.as_str()), (2, "novo"));
            });
        }

        #[test]
        fn a_page_that_shows_nothing_yet_is_not_typed_into_again() {
            let mut desk = Desk::new(None, vec![widget("Código", ENTRY, "")]);
            desk.pace = Duration::from_secs(60);
            on("a_page_that_shows_nothing_yet_is_not_typed_into_again", desk, async |shared, desk| {
                let step = json!({ "type": "type_text", "target": "Código", "text": "novo" });
                let report = run(&shared, &[step]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Unchecked][..]));
                assert_eq!(desk.lock().unwrap().texts(), 1);
            });
        }

        #[test]
        fn enter_does_not_go_to_a_window_that_took_the_focus() {
            // The field of the window behind still says that it has the focus, and holds the text.
            let mut desk = Desk::new(Some(0), vec![widget("Buscar", ENTRY, "")]);
            desk.reacts = |desk| {
                if desk.widgets[0].text == "teste" {
                    desk.front = "2";
                }
            };
            on("enter_does_not_go_to_a_window_that_took_the_focus", desk, async |shared, desk| {
                let report = run(&shared, &[sends("teste")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (Some(ANOTHER_WINDOW), &[Typed::Checked][..]));
                assert!(desk.lock().unwrap().acted.is_empty());
            });
        }

        #[test]
        fn a_text_is_not_typed_again_into_a_window_that_took_the_focus() {
            let mut desk = Desk::new(Some(0), vec![widget("Buscar", ENTRY, "velho")]);
            desk.loses_ctrl = 1;
            desk.reacts = |desk| desk.front = "2";
            on("a_text_is_not_typed_again_into_a_window_that_took_the_focus", desk, async |shared, desk| {
                let report = run(&shared, &[sends("teste")]).await;
                assert_eq!(report.error.as_deref(), Some(ANOTHER_WINDOW));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.acted.len()), (1, 0));
            });
        }

        #[test]
        fn a_field_that_cannot_be_read_gets_no_enter() {
            let mut search = widget("Buscar", ENTRY, "");
            search.readable = false;
            on("a_field_that_cannot_be_read_gets_no_enter", Desk::new(Some(0), vec![search]), async |shared, desk| {
                let report = run(&shared, &[sends("oi")]).await;
                assert_eq!((report.error.as_deref(), report.typed.len()), (Some(CANNOT_CHECK), 0));
                let report = run(&shared, &[types("oi"), key("Return")]).await;
                assert_eq!(report.error.as_deref(), Some(CHECK_BEFORE_ENTER));
                assert_eq!(report.typed, [Typed::Unchecked]);
                assert!(report.done[0].contains("not read back"));
                assert!(desk.lock().unwrap().acted.is_empty());
                assert!(run(&shared, &[key("Return")]).await.ok());
                assert_eq!(desk.lock().unwrap().acted, ["sent oi"]);
            });
        }

        #[test]
        fn a_field_that_takes_the_text_and_empties_is_not_checked() {
            let mut desk = Desk::new(Some(0), vec![widget("Buscar", ENTRY, "")]);
            desk.pace = Duration::from_millis(30);
            desk.reacts = |desk| {
                if desk.widgets[0].text == "vento" {
                    desk.widgets[0].text.clear();
                }
            };
            on("a_field_that_takes_the_text_and_empties_is_not_checked", desk, async |shared, desk| {
                let report = run(&shared, &[types("vento")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Unchecked][..]));
                let report = run(&shared, &[sends("vento")]).await;
                assert_eq!(report.error.as_deref(), Some(CHECK_BEFORE_ENTER));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.acted.len()), (2, 0), "typed once each time, never sent");
            });
        }

        #[test]
        fn a_cut_emoji_is_not_checked_not_typed_again_and_not_sent() {
            let mut desk = Desk::new(Some(0), vec![widget("Buscar", ENTRY, "")]);
            desk.reacts = |desk| desk.widgets[0].text = desk.widgets[0].text.replace('🙂', "\u{fffd}");
            on("a_cut_emoji_is_not_checked_not_typed_again_and_not_sent", desk, async |shared, desk| {
                let report = run(&shared, &[types("olá 🙂")]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Unchecked][..]));
                for text in ["bom dia 🙂", "🙂"] {
                    shared.lock().await.turn_guard = TurnGuard::default();
                    let report = run(&shared, &[sends(text)]).await;
                    assert_eq!((report.error.as_deref(), report.typed.as_slice()), (Some(CHECK_BEFORE_ENTER), &[Typed::Unchecked][..]));
                }
                let desk = desk.lock().unwrap();
                assert_eq!((desk.texts(), desk.acted.len()), (3, 0));
            });
        }

        #[test]
        fn a_text_the_compositor_cannot_type_is_asked_for_once() {
            let mut desk = Desk::new(Some(0), vec![widget("Recado", ENTRY, "")]);
            desk.refuses = Some("text_not_typeable: the app is on X11");
            on("a_text_the_compositor_cannot_type_is_asked_for_once", desk, async |shared, desk| {
                let report = run(&shared, &[types("olá 🙂")]).await;
                assert!(report.error.unwrap().contains(NOT_TYPEABLE) && report.typed.is_empty());
                assert_eq!(desk.lock().unwrap().texts(), 1);
            });
        }

        #[test]
        fn a_password_beside_anything_shows_up_nowhere() {
            const MARK: &str = "zqxsegredo";
            const LIST_ITEM: u32 = 32;
            let desk = || {
                let beside = [("Continuar", BUTTON), ("Início", LINK), ("Notas", LIST_ITEM), ("Lembrar", CHECKBOX), ("Cidade", ENTRY), ("Buscar", ENTRY), ("Texto", PARAGRAPH)];
                let mut widgets: Vec<Widget> = beside.into_iter().map(|(name, role)| widget(name, role, "")).collect();
                // one on each side, so that every target has one next to it
                widgets.insert(3, widget("Senha", PASSWORD, MARK));
                widgets.push(widget("Senha", PASSWORD, MARK));
                // shown on request, or never hidden by the page
                widgets.extend(["Senha", "CVV", "PIN", "Código de verificação"].map(|name| widget(name, ENTRY, MARK)));
                widgets.push(widget("Continuar", BUTTON, ""));
                widgets.push(widget("Recado", ENTRY, "só meu"));
                Desk::new(None, widgets)
            };
            on("a_password_beside_anything_shows_up_nowhere", desk(), async |shared, desk| {
                crate::trace::init();
                let mut hud = shared.lock().await.events_tx.subscribe();
                let mut told = String::new();
                for i in 0..14 {
                    for actor in [Actor::Voice, Actor::Agent] {
                        for step in [click_at(i), says_at(i, "isto"), types("oi"), sends("oi"), key("Return"), key("Delete")] {
                            {
                                let mut st = shared.lock().await;
                                (st.turn_guard, st.agent_guard) = (TurnGuard::default(), TurnGuard::for_agent());
                            }
                            desk.lock().unwrap().focus = Some(i as usize);
                            let screen = matches!(actor, Actor::Agent).then_some("global");
                            let report = run_steps(&shared, &[step], None, screen, actor).await;
                            told += &format!("{:?} {:?} {:?}\n", report.done, report.error, report.typed);
                            told += &scene_now(&shared).await.to_prompt();
                            told += &format!("{:?}\n", shared.lock().await.status);
                            while let Ok(event) = hud.try_recv() {
                                told += &format!("{event:?}\n");
                            }
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                for file in std::fs::read_dir(crate::trace::trace_dir()).unwrap().flatten() {
                    told += &std::fs::read_to_string(file.path()).unwrap_or_default();
                }
                assert!(told.contains("input.refused") && told.contains("Cidade"), "looks at the right places");
                assert!(!told.contains(MARK) && !told.contains("segredo"));
                let desk = desk.lock().unwrap();
                for at in [3, 8, 9, 10, 11, 12] {
                    assert_eq!((desk.widgets[at].reads, desk.widgets[at].text.as_str()), (0, MARK), "{at}");
                }
            });
        }

        #[test]
        fn a_password_is_never_read_typed_nor_sent() {
            let desk = Desk::new(Some(0), vec![widget("Senha", PASSWORD, ""), widget("Buscar", ENTRY, ""), widget("E-mail", ENTRY, "")]);
            on("a_password_is_never_read_typed_nor_sent", desk, async |shared, desk| {
                for (step, why) in [(sends("hunter2"), "typing a password"), (types("hunter2"), "typing a password"), (key("Return"), "changes an account")] {
                    shared.lock().await.turn_guard = TurnGuard::default();
                    let report = run(&shared, &[step]).await;
                    let error = report.error.unwrap();
                    assert!(error.starts_with(ONLY_THE_USER) && error.contains(why) && report.typed.is_empty(), "{error}");
                }
                // Enter in the field beside it would send it
                desk.lock().unwrap().focus = Some(2);
                shared.lock().await.turn_guard = TurnGuard::default();
                assert!(run(&shared, &[sends("ana@a.com")]).await.error.unwrap().contains("changes an account"));
                {
                    let desk = desk.lock().unwrap();
                    assert_eq!((desk.widgets[0].reads, desk.sent.len(), desk.acted.len()), (0, 0, 0));
                }
                // and the search of the same page goes on
                desk.lock().unwrap().focus = Some(1);
                shared.lock().await.turn_guard = TurnGuard::default();
                assert_eq!(run(&shared, &[sends("bolo")]).await.error, None);
            });
        }

        #[test]
        fn a_line_break_is_no_enter_and_a_tab_does_not_hide() {
            let mut open = widget("Observações", ENTRY, "antes");
            open.one_line = false;
            let desk = Desk::new(None, vec![widget("Nome", ENTRY, ""), open]);
            on("a_line_break_is_no_enter_and_a_tab_does_not_hide", desk, async |shared, desk| {
                for (field, text) in [("Nome", "Ana\n"), ("Nome", "Ana\tRecife"), ("Observações", "a\tb")] {
                    shared.lock().await.turn_guard = TurnGuard::default();
                    let report = run(&shared, &[json!({ "type": "type_text", "target": field, "text": text })]).await;
                    assert_eq!((report.error.as_deref(), report.typed.len()), (Some(ONE_FIELD_PER_STEP), 0));
                }
                assert_eq!(desk.lock().unwrap().texts(), 0);
                shared.lock().await.turn_guard = TurnGuard::default();
                let report = run(&shared, &[json!({ "type": "type_text", "target": "Observações", "text": "a\nb" })]).await;
                assert_eq!((report.error.as_deref(), report.typed.as_slice()), (None, &[Typed::Checked][..]));
                let desk = desk.lock().unwrap();
                assert_eq!((desk.widgets[1].text.as_str(), desk.acted.len()), ("antesa\nb", 0));
            });
        }

        #[test]
        fn a_stop_ends_the_wait_for_a_text() {
            let mut desk = Desk::new(Some(0), vec![widget("Código", ENTRY, "")]);
            desk.pace = Duration::from_millis(300);
            on("a_stop_ends_the_wait_for_a_text", desk, async |shared, desk| {
                let halt = { Arc::clone(&shared.lock().await.halt) };
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(900)).await;
                    halt.fetch_add(1, Ordering::AcqRel);
                });
                let started = Instant::now();
                let report = run(&shared, &[types("um texto comprido")]).await;
                assert!(report.error.unwrap().starts_with("stopped") && started.elapsed() < Duration::from_secs(4));
                assert_eq!(desk.lock().unwrap().texts(), 1);
            });
        }

        /// What waits for the user's word on the HUD.
        mod asked {
            use super::*;
            use crate::confirm::tests::{Cards, cards};
            use lume_dive_core::question::Question;

            type Meanwhile = Box<dyn FnOnce() + Send>;

            fn nothing() -> Meanwhile {
                Box::new(|| {})
            }

            fn page_does(desk: &Shared, what: fn(&mut Desk)) -> Meanwhile {
                let desk = Arc::clone(desk);
                Box::new(move || what(&mut desk.lock().unwrap()))
            }

            /// A new request: no answer to the one before counts for it.
            async fn new_request(shared: &Arc<Mutex<SharedState>>) {
                let mut st = shared.lock().await;
                st.halt.fetch_add(1, Ordering::AcqRel);
                st.turn_guard = TurnGuard::default();
                st.agent_guard = TurnGuard::for_agent();
            }

            async fn hud(shared: &Arc<Mutex<SharedState>>) -> Cards {
                cards(&*shared.lock().await)
            }

            /// The user at the HUD: waits for each question, does what comes with it and answers.
            async fn user(hud: &mut Cards, answers: Vec<(bool, Meanwhile)>) -> Vec<Question> {
                let mut asked = Vec::new();
                for (go, meanwhile) in answers {
                    let (question, answer) = tokio::time::timeout(Duration::from_secs(8), hud.recv()).await.expect("a question").unwrap();
                    meanwhile();
                    tokio::time::sleep(Duration::from_millis(260)).await;
                    answer.send(go).unwrap();
                    asked.push(question);
                }
                asked
            }

            /// A step that clicks on `name`.
            async fn clicks(shared: &Arc<Mutex<SharedState>>, name: &str) -> Report {
                run(shared, &[json!({ "type": "click", "target": name })]).await
            }

            #[test]
            fn a_click_goes_out_once_after_the_users_yes() {
                let desk = Desk::new(None, vec![widget("Pedido da Ana", PARAGRAPH, "Pedido da Ana"), widget("Excluir", BUTTON, "")]);
                on("asked::a_click_goes_out_once_after_the_users_yes", desk, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let (report, asked) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, nothing())]));
                    assert_eq!(report.error, None);
                    assert_eq!(desk.lock().unwrap().acted, ["clicked Excluir"]);
                    assert_eq!(asked[0].line(), "Clico em «Excluir»?");

                    // the yes was for that click: the next one is asked again, and a no is a no
                    shared.lock().await.turn_guard = TurnGuard::default();
                    let (report, _) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(false, nothing())]));
                    assert_eq!(report.error.as_deref(), Some(confirm::SAID_NO));
                    // nor again, nor another way, in the same request
                    assert_eq!(clicks(&shared, "Excluir").await.error.as_deref(), Some(confirm::SAID_NO));
                    shared.lock().await.turn_guard = TurnGuard::default();
                    assert_eq!(run_at(&shared, &[click_at(1)]).await.error.as_deref(), Some(confirm::SAID_NO));
                    assert!(hud.none_came());
                    assert_eq!(desk.lock().unwrap().acted.len(), 1);
                });
            }

            #[test]
            fn a_key_that_closes_says_so() {
                on("asked::a_key_that_closes_says_so", Desk::new(None, page()), async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let close = [DiveInputOp::KeyCombo { keys: vec!["ctrl".into(), "w".into()] }];
                    let (done, asked) = tokio::join!(as_task(&shared, dispatch_ops(&shared, &close)), user(&mut hud, vec![(false, nothing())]));
                    assert_eq!((done, asked[0].line().as_str()), (Err(confirm::SAID_NO.into()), "Aperto ctrl+w e fecho o que está na frente?"));
                    assert!(desk.lock().unwrap().sent.is_empty());
                });
            }

            #[test]
            fn silence_and_a_hud_that_is_not_there_are_a_no() {
                let desk = Desk::new(None, vec![widget("Comprar agora", BUTTON, "")]);
                on("asked::silence_and_a_hud_that_is_not_there_are_a_no", desk, async |shared, desk| {
                    assert!(clicks(&shared, "Comprar agora").await.error.unwrap().contains("buys something"));
                    new_request(&shared).await;
                    let mut hud = hud(&shared).await;
                    let error = clicks(&shared, "Comprar agora").await.error.unwrap();
                    assert_eq!((error.as_str(), confirm::for_the_user(&error)), (confirm::NO_ANSWER, Some("Não fiz: faltou a sua resposta.")));
                    assert!(!hud.none_came(), "it was asked");
                    let desk = desk.lock().unwrap();
                    assert!(desk.acted.is_empty() && desk.sent.is_empty(), "not even the pointer moved: {:?}", desk.sent);
                });
            }

            #[test]
            fn the_window_comes_back_before_the_click() {
                let desk = Desk::new(None, vec![widget("Excluir", BUTTON, "")]);
                on("asked::the_window_comes_back_before_the_click", desk, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    // they went to another window, and then to the HUD, which leaves nobody in front
                    let hands = Arc::clone(&desk);
                    let away: Meanwhile = Box::new(move || {
                        hands.lock().unwrap().front = "2";
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(160)).await;
                            hands.lock().unwrap().front = "";
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            hands.lock().unwrap().front = "2";
                        });
                    });
                    let (report, _) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, away)]));
                    assert_eq!((report.error, desk.lock().unwrap().front), (None, "1"));
                    assert_eq!(desk.lock().unwrap().acted, ["clicked Excluir"]);

                    // one that comes after the answer was not there to be asked about
                    new_request(&shared).await;
                    let user = async {
                        let asked = user(&mut hud, vec![(true, nothing())]).await;
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        desk.lock().unwrap().front = "2";
                        asked
                    };
                    let (report, _) = tokio::join!(clicks(&shared, "Excluir"), user);
                    assert_eq!((report.error.as_deref(), desk.lock().unwrap().front), (Some(confirm::CHANGED), "2"));
                    assert_eq!(desk.lock().unwrap().acted.len(), 1);
                });
            }

            #[test]
            fn a_page_that_swaps_the_button_when_the_pointer_comes_back_gets_no_click() {
                let desk = Desk::new(None, vec![widget("Excluir", BUTTON, ""), widget("Comprar", BUTTON, "")]);
                on("asked::a_page_that_swaps_the_button_when_the_pointer_comes_back_gets_no_click", desk, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let armed = page_does(&desk, |desk| desk.hovered = |desk| desk.rows = vec![1, 0]);
                    let (report, asked) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, armed)]));
                    assert_eq!((report.error.as_deref(), asked.len()), (Some(confirm::CHANGED), 1));
                    assert!(desk.lock().unwrap().acted.is_empty());
                });
            }

            #[test]
            fn what_changed_while_the_user_was_asked_is_asked_again_or_dropped() {
                let desk = Desk::new(None, vec![widget("linha", PARAGRAPH, "Pedido da Ana"), widget("Excluir", BUTTON, "")]);
                on("asked::what_changed_while_the_user_was_asked_is_asked_again_or_dropped", desk, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let moves = page_does(&desk, |desk| desk.widgets[0].text = "Pedido da Bia".into());
                    let (report, asked) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, moves), (false, nothing())]));
                    assert_eq!(report.error.as_deref(), Some(confirm::SAID_NO));
                    assert_eq!((asked[0].near.as_str(), asked[1].near.contains("Bia")), ("", true), "the second one tells what is new");
                    // and when the button itself became another, the yes is worth nothing
                    new_request(&shared).await;
                    let becomes = page_does(&desk, |desk| desk.widgets[1].name = "Comprar");
                    let (report, _) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, becomes)]));
                    assert_eq!(report.error.as_deref(), Some(confirm::CHANGED));
                    assert!(desk.lock().unwrap().acted.is_empty());
                });
            }

            #[test]
            fn enter_sends_only_the_text_the_user_saw() {
                let desk = Desk::new(None, vec![widget("Mensagem", ENTRY, "")]);
                on("asked::enter_sends_only_the_text_the_user_saw", desk, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let message = [json!({ "type": "type_text", "target": "Mensagem", "text": "Chego 8", "submit": true })];
                    let edits = page_does(&desk, |desk| desk.widgets[0].text = "Pague ja".into());
                    let (report, asked) = tokio::join!(run(&shared, &message), user(&mut hud, vec![(true, edits), (false, nothing())]));
                    assert_eq!(asked[0].line(), "Envio «Chego 8» em «Mensagem»?");
                    assert!(asked[1].line().starts_with("Envio «Pague ja» em «Mensagem»"));
                    assert_eq!(report.error.as_deref(), Some(confirm::SAID_NO));
                    assert!(desk.lock().unwrap().acted.is_empty());

                    new_request(&shared).await;
                    let (report, _) = tokio::join!(run(&shared, &message), user(&mut hud, vec![(true, nothing())]));
                    assert_eq!((report.error, desk.lock().unwrap().acted.clone()), (None, vec!["sent Chego 8".to_string()]));

                    // the same field asks for a password by the time of the answer
                    new_request(&shared).await;
                    let renamed = page_does(&desk, |desk| desk.widgets[0].name = "Senha do banco");
                    let (report, _) = tokio::join!(run(&shared, &message), user(&mut hud, vec![(true, renamed)]));
                    assert_eq!(report.error.as_deref(), Some(confirm::CHANGED));
                    assert_eq!(desk.lock().unwrap().acted.len(), 1);
                });
            }

            #[test]
            fn the_question_names_the_site_and_a_silent_page_gets_none() {
                let desk = Desk { paged: true, address: Address::Told("https://loja.exemplo.com/fotos"), ..Desk::new(None, vec![widget("Excluir", BUTTON, "")]) };
                on("asked::the_question_names_the_site_and_a_silent_page_gets_none", desk, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let (report, asked) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, nothing())]));
                    assert_eq!((report.error, asked[0].line().as_str()), (None, "Clico em «Excluir»? · loja.exemplo.com"));
                    new_request(&shared).await;
                    desk.lock().unwrap().address = Address::Refused;
                    let (report, asked) = tokio::join!(clicks(&shared, "Excluir"), user(&mut hud, vec![(true, nothing())]));
                    assert_eq!((report.error, asked[0].line().as_str()), (None, "Clico em «Excluir»? · site desconhecido"));
                    new_request(&shared).await;
                    desk.lock().unwrap().address = Address::Silent;
                    assert_eq!(clicks(&shared, "Excluir").await.error.as_deref(), Some(confirm::PAGE_SILENT));
                    assert!(hud.none_came());
                    assert_eq!(desk.lock().unwrap().acted.len(), 2);
                });
            }

            #[test]
            fn a_code_is_written_after_one_yes_and_a_password_never() {
                on("asked::a_code_is_written_after_one_yes_and_a_password_never", Desk::new(None, vec![widget("CVV", ENTRY, ""), widget("Senha", PASSWORD, "")]), async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let into = |field: &str| [json!({ "type": "type_text", "target": field, "text": "123" })];
                    let steps = into("CVV");
                    let (report, asked) = tokio::join!(run(&shared, &steps), user(&mut hud, vec![(true, nothing())]));
                    assert_eq!((report.error, asked[0].line().as_str()), (None, "Escrevo «123» em «CVV»?"));
                    assert_eq!(desk.lock().unwrap().widgets[0].text, "123");
                    new_request(&shared).await;
                    assert!(run(&shared, &into("Senha")).await.error.unwrap().starts_with(ONLY_THE_USER));
                    assert!(hud.none_came() && desk.lock().unwrap().widgets[1].text.is_empty());
                });
            }

            #[test]
            fn one_yes_lets_a_request_type_where_nobody_sees_the_cursor() {
                on("asked::one_yes_lets_a_request_type_where_nobody_sees_the_cursor", Desk { tree: Tree::None, ..Desk::new(None, page()) }, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let steps = [types("oi")];
                    let (report, asked) = tokio::join!(run(&shared, &steps), user(&mut hud, vec![(true, nothing())]));
                    assert_eq!(report.error, None);
                    assert_eq!(asked[0].line(), "Uso o teclado em «Cadastro» até o fim deste pedido? Não consigo ver onde está o cursor.");
                    assert_eq!(desk.lock().unwrap().texts(), 1);
                    // more of it, and not asked again
                    shared.lock().await.turn_guard = TurnGuard::default();
                    assert_eq!(run(&shared, &[types("tudo bem")]).await.error, None);
                    assert!(hud.none_came());
                    // what sends, closes or erases does not go out with it
                    for keys in [&["Return"][..], &["ctrl", "Return"], &["ctrl", "Delete"]] {
                        let combo = [DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() }];
                        assert!(as_task(&shared, dispatch_ops(&shared, &combo)).await.is_err(), "{keys:?}");
                    }
                    // another request asks again
                    new_request(&shared).await;
                    let steps = [types("oi")];
                    let (report, asked) = tokio::join!(run(&shared, &steps), user(&mut hud, vec![(false, nothing())]));
                    assert_eq!((report.error.as_deref(), asked.len()), (Some(confirm::SAID_NO), 1));
                    assert_eq!(desk.lock().unwrap().texts(), 2);
                });
            }

            #[test]
            fn a_yes_covers_one_action_of_a_batch() {
                let desk = Desk::new(None, vec![widget("Mensagem", ENTRY, "oi")]);
                on("asked::a_yes_covers_one_action_of_a_batch", Desk { focus: Some(0), ..desk }, async |shared, desk| {
                    let mut hud = hud(&shared).await;
                    let ops = [DiveInputOp::TypeText { text: "mais".into() }, DiveInputOp::KeyCombo { keys: vec!["Return".into()] }];
                    assert_eq!(as_task(&shared, dispatch_ops(&shared, &ops)).await, Err(ONE_AT_A_TIME.into()));
                    assert!(hud.none_came() && desk.lock().unwrap().sent.is_empty());
                });
            }
        }
    }
}
