// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns "click the search box and type X" into verified input.
//!
//! Every pointer step goes through the same pipeline, and every stage is traced:
//! 1. **resolve** the target: scene element id → exact name → visual specialist → raw point
//! 2. **re-check** it live: moved? scrolled away? covered by something?
//! 3. **act** through `lume-comp` and only there: it holds each input to the window of the step
//! 4. **confirm**: text is only typed after the intended field owns keyboard focus, and Enter
//!    is only pressed after the field was read back and holds that text
//!
//! The voice model acts like a person: a few steps at a time, single keys and no shortcuts, the
//! address bar only for addresses, and it stops between two steps when the user speaks.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::{DaemonEvent, DivePhase, StepEntry};
use lume_dive_core::safety::is_window_blocked;
use lume_wm::lume_comp::{DiveFailure, classify_dive_error};
use lume_wm::{DiveInputOp, DiveMode, DiveMouseButton, WmState, WmWindow};
use lume_dive_core::config::DiveConfig;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::brake::{Action, Brake, Touch};
use crate::capture::{CapturedFrame, capture_screen};
use crate::daemon::{
    DIVE_OFF, STOPPED, SharedState, as_task, dispatch_ops, remap_point, return_lease, take_lease, task_gen, update_wm_state,
};
use crate::glide::{self, Pace, Reach};
use crate::look::MARK_BASE;
use crate::scene::{Element, Leaving, Scene, SceneClient, scene_event};
use crate::trace;
use crate::window::{focused_id, hold_step_to, hold_step_to_focus, in_step, step_window};

/// Resolution sent to the visual specialist. Windows up to this size are sent 1:1.
pub const AIM_CAPTURE_DIM: u32 = 1536;
/// A scene younger than this can be reused to look up a name.
const SCENE_FRESH: Duration = Duration::from_millis(1500);
const FOCUS_TIMEOUT: Duration = Duration::from_millis(350);
/// How long a field may take to show what was typed before it counts as wrong.
const TEXT_TIMEOUT: Duration = Duration::from_millis(400);
/// Steps in one batch of the voice model: three moves of a game, a click on the cell and its key each.
/// It stops between any two of them when the user speaks.
const MAX_STEPS: usize = 6;
/// Other programs on MCP fill whole boards and forms, two steps per field.
const MAX_AGENT_STEPS: usize = 240;
/// Batches for one request of the user. A whole game is one request, one move per batch.
const MAX_BATCHES_PER_TURN: usize = 80;
const MAX_AGENT_BATCHES: usize = 120;
const PICTURE_TIMEOUT: Duration = Duration::from_millis(1500);
/// Time an app gets to react before the first look.
const FIRST_LOOK: Duration = Duration::from_millis(220);
const LOOK_EVERY: Duration = Duration::from_millis(90);
/// A target that is not on the list yet: how long a window that stands still is watched for it.
const QUIET_STILL: Duration = Duration::from_millis(700);
/// The same after a step, or after something moved: what a page shows first is rarely all of it.
const QUIET_MOVING: Duration = Duration::from_millis(2500);
/// A page that keeps moving, as one with a clock does, is not watched for longer than this.
const MOST_MOVING: Duration = Duration::from_secs(8);
/// The same for a page that is still on its way.
const MOST_LOADING: Duration = Duration::from_secs(12);
/// All the time one target may take: every look at the list and every picture. Then the user hears
/// that it was not found, which is better than a screen where nothing happens.
const MOST_PER_TARGET: Duration = Duration::from_secs(15);
/// How long a page that loads holds back the picture: some never stop loading.
const LOADING_BEFORE_PICTURE: Duration = Duration::from_secs(3);
/// How long the user's stop may go unnoticed during a wait.
const STOP_EVERY: Duration = Duration::from_millis(20);
/// The `wait` step.
const WAIT_DEFAULT: Duration = Duration::from_secs(10);
const WAIT_MOST: Duration = Duration::from_secs(30);
/// All the waits of a batch together. A quick step of a typed prompt has 60 s for everything.
const WAITS_PER_BATCH: Duration = Duration::from_secs(30);
/// Waits and targets of a batch of a prompt together. No step begins after it, so that the last one
/// and the look at the result still fit in the 60 s of a quick step. Programs on MCP have no such limit.
const MOST_PER_BATCH: Duration = Duration::from_secs(45);
/// How long a window must stand still to count as ready.
const WAIT_CALM: Duration = Duration::from_millis(700);
const ELSEWHERE: &str = "another window or page came to the front while waiting, so nothing was done there";
const STILL_LEAVING: &str = "the link was clicked and its page has not come yet, so nothing was done on the old one. \
     If it is a download, go on in a new batch";
const WAITS_OVER: &str = "this batch has no time left to wait, so nothing was looked at. Go on in a new batch";
const BATCH_OVER: &str = "this batch took too long, so this step and the ones after it were not done. Go on in a new batch";
const STOPPED_WAITING: &str = "stopped while waiting: the user spoke or took the controls back";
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
    /// The last thing that went wrong, for the user.
    trouble: Option<String>,
    /// The last batch that did something. A wait is not one: what ran before it still counts.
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
            let why = self.trouble.as_deref().unwrap_or("unknown reason");
            return Err(format!(
                "stopped: {MAX_FAILURES} attempts in a row failed, the last one because: {why}. \
                 Do not act again; tell the user in one sentence what did not work"
            ));
        }
        // Scrolling again by the same amount is how one goes on, and it reports when nothing moved.
        // Waiting changes nothing on the screen, so it neither repeats a step nor makes it a new one.
        let intent = acts(intent);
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
                Some(error) => format!(
                    "NOT done: this exact action failed a moment ago ({error}) and the screen is the same. \
                     Try a different way, or tell the user it did not work and why"
                ),
            });
        }
        self.batches += 1;
        Ok(())
    }

    /// `in_vain`: the error is of a wait, and the steps of the batch were done.
    fn record(&mut self, mut batch: LastBatch, in_vain: bool) {
        batch.intent = acts(&batch.intent);
        if let Some(error) = &batch.error {
            self.failures += 1;
            self.trouble = Some(error.clone());
        }
        if in_vain {
            batch.error = None;
        } else if batch.error.is_none() && !batch.intent.is_empty() {
            self.failures = 0;
        }
        if batch.intent.is_empty() {
            return;
        }
        self.last = Some(batch);
    }
}

/// The steps that do something.
fn acts(intent: &[String]) -> Vec<String> {
    intent.iter().filter(|step| !step.starts_with("wait ")).cloned().collect()
}

const STATE_MULTI_LINE: u32 = 17;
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
    Wait { until: Until, limit: Duration },
}

/// What a `wait` step waits for.
#[derive(Debug, Clone, PartialEq)]
pub enum Until {
    /// A control or a text on the window holds these words.
    Shows(String),
    Gone(String),
    /// The page came and stands still.
    Calm,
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
        "wait" => {
            let seconds = number("seconds").unwrap_or(WAIT_DEFAULT.as_secs_f64());
            let limit = Duration::from_secs_f64(seconds.clamp(0.1, WAIT_MOST.as_secs_f64()));
            let until = match (text("for").or_else(|| text("target")), text("gone")) {
                (Some(_), Some(_)) => return Err("wait takes `for` or `gone`, not both".into()),
                (Some(words), None) => Until::Shows(words),
                (None, Some(words)) => Until::Gone(words),
                (None, None) => Until::Calm,
            };
            Ok(Step::Wait { until, limit })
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
fn shortcut(keys: &[String]) -> Option<String> {
    const MODIFIERS: &[&str] = &["ctrl", "control", "alt", "altgr", "super", "meta", "cmd", "win", "logo", "shift"];
    let mixed = keys.len() != 1
        || keys.iter().any(|k| MODIFIERS.contains(&k.trim().to_lowercase().as_str()) || (k.trim().len() > 1 && k.contains('+')));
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

fn is_browser(app_id: &str) -> bool {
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
    let Some(after) = settle(shared, before, Expect::Window).await else { return STOPPED_WAITING.into() };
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
/// `None` once the user stopped the task: nothing follows, so there is nothing to look at.
async fn settle(shared: &Arc<Mutex<SharedState>>, before: &Scene, expect: Expect) -> Option<Arc<Scene>> {
    unless_stopped(shared, settled(shared, before, expect)).await.ok()
}

async fn settled(shared: &Arc<Mutex<SharedState>>, before: &Scene, expect: Expect) -> Arc<Scene> {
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

/// What the steps before this one leave for the next: where a click landed, and what is still to come
/// of it.
#[derive(Debug, Default)]
struct Trail {
    click: Option<Aimed>,
    /// When the last step that can change the page ran.
    acted: Option<Instant>,
    /// The link it clicked, while its page has not come.
    leaving: Option<Leaving>,
    /// Another step comes after this one.
    more: bool,
    /// Time spent in `wait` steps.
    waited: Duration,
    /// When the batch must be over, if it has to be.
    deadline: Option<Instant>,
}

impl Trail {
    fn left(&self) -> Duration {
        self.deadline.map_or(Duration::MAX, |at| at.saturating_duration_since(Instant::now()))
    }
}

/// How long a target that is not there yet is worth waiting for. A window that stands still is given
/// up soon; one that moves or loads gets longer, up to a limit.
#[derive(Debug, Clone, Copy)]
struct Patience {
    started: Instant,
    /// Last sign that more may come: a step, or a change of the list.
    moved: Option<Instant>,
}

impl Patience {
    fn over(&self, now: Instant, arriving: bool) -> bool {
        let waited = now.saturating_duration_since(self.started);
        if arriving {
            return waited >= MOST_LOADING;
        }
        let (since, quiet) = self.moved.map_or((self.started, QUIET_STILL), |at| (at, QUIET_MOVING));
        waited >= MOST_MOVING || now.saturating_duration_since(since) >= quiet
    }
}

/// Runs `work` until the user stops the task. The stop is looked at before every step of the work, so
/// a request to an app that was not sent by then never is, and one in flight is let go.
async fn unless_stopped<T>(
    shared: &Arc<Mutex<SharedState>>,
    work: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    let task = task_gen(shared).await;
    let halt = { Arc::clone(&shared.lock().await.halt) };
    let mut tick = tokio::time::interval(STOP_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let stop = std::future::poll_fn(|cx| {
        while tick.poll_tick(cx).is_ready() {}
        if halt.load(Ordering::Acquire) == task { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
    });
    tokio::select! {
        biased;
        () = stop => Err(STOPPED_WAITING.into()),
        done = work => Ok(done),
    }
}

/// Holds the lease during a wait, because Esc twice and the screen lock reach the Dive through it.
/// A `lume-comp` that refuses it (the screen is locked) ends the wait: nobody could stop it, and it
/// would act the moment the user unlocks the screen.
async fn hold_controls(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    if shared.lock().await.lease.is_some() {
        return Ok(());
    }
    match take_lease(shared).await {
        Ok(lease) => {
            return_lease(shared, Some(lease)).await;
            Ok(())
        }
        // No compositor to refuse anything, as in an older session.
        Err(err) if classify_dive_error(&err) == DiveFailure::NoDiveProtocol => Ok(()),
        Err(err) => Err(format!("stopped waiting: {err}")),
    }
}

/// The window as it is now. The scene is not kept, see [`crate::scene::SceneClient::glance`].
async fn glance(shared: &Arc<Mutex<SharedState>>) -> Result<(WmState, Scene), String> {
    hold_controls(shared).await?;
    let wm = fresh_wm(shared).await;
    let (client, blocked) = {
        let st = shared.lock().await;
        let blocked = focused_window(&wm).is_some_and(|w| is_window_blocked(&w.app_id, &w.title, &st.config));
        (st.scene_client.clone(), blocked)
    };
    // Sensitive windows are never read, not even their labels.
    let scene = if blocked { client.glance(&WmState::default()).await } else { client.glance(&wm).await };
    Ok((wm, scene))
}

/// Keeps the scene a wait ended with: its ids go to the model, and the next step looks it up.
async fn keep(shared: &Arc<Mutex<SharedState>>, scene: Scene) -> Arc<Scene> {
    let client = { shared.lock().await.scene_client.clone() };
    let scene = client.remember(scene).await;
    shared.lock().await.scene_built_at = Some(Instant::now());
    scene
}

/// What a wait for a target on the list came to.
struct Sought {
    wm: WmState,
    scene: Arc<Scene>,
    element: Option<Element>,
}

/// What a list that is read again must show. Never something with a similar name: the picture decides
/// about a name the model did not give in full.
#[derive(Clone, Copy)]
enum Wanted<'a> {
    /// An element that was already listed: the same thing on a page that was drawn again.
    Again(&'a Element),
    /// What the model says it is called.
    Named(&'a str),
}

/// Whether an element may be clicked while the page a link left is still there: only one of the window
/// itself, such as a tab. The next page may have the same button.
fn stays(element: &Element, leaving: bool) -> bool {
    !leaving || element.page.is_none()
}

/// A target that was not found: whether it may still come.
enum Missed {
    NotYet(String),
    /// Another look changes nothing: something private is open, no picture, no answer, covered.
    Final(String),
}

impl Wanted<'_> {
    fn on(self, scene: &Scene) -> Option<&Element> {
        match self {
            Self::Again(old) => scene.find_exact(&old.name, Some(old.role)),
            Self::Named(name) => scene.find_exact(name, None),
        }
    }

    /// Whether `now` is a place to look in, when the search began at `seen`. An id is a place on the
    /// page it was listed on, whatever this batch opened since.
    fn belongs(self, now: &Scene, seen: &Scene, before: &WmState, acted: bool) -> bool {
        match self {
            Self::Again(_) => !now.window_id.is_empty() && now.is_page_of(seen),
            // Nothing of this batch asked for another page, unless one was already coming.
            Self::Named(_) => {
                is_meant(&now.window_id, &seen.window_id, before, acted)
                    && (acted || seen.loading || now.is_page_of(seen))
            }
        }
    }
}

/// Whether the window in front is one to act on after a wait that began with `before` and the
/// windows of `wm`. The user may have gone to another one, where the same name is another thing:
/// only a window that opened since then counts, and only when a step of this batch may have opened it.
fn is_meant(window: &str, before: &str, wm: &WmState, acted: bool) -> bool {
    // No window in front, or one that Dive must not read, is not a place to act on.
    !window.is_empty() && (window == before || acted && !wm.windows.iter().any(|w| w.id == window))
}

/// Reads the list again until `wanted` is on it. With `picture_next` it only waits for a page that is
/// on its way, because the picture may show what the list does not; without, until patience ends.
/// `since` is when the search for this target began, however many times it comes here.
async fn seek(
    shared: &Arc<Mutex<SharedState>>,
    wanted: Wanted<'_>,
    seen: &Scene,
    before: &WmState,
    trail: &Trail,
    picture_next: bool,
    since: Instant,
) -> Result<Sought, String> {
    let client = { shared.lock().await.scene_client.clone() };
    let started = Instant::now();
    let mut patience = Patience { started: since, moved: trail.acted };
    let mut content = seen.content();
    let mut looks = 0u32;
    let sought = async {
        loop {
            let (wm, scene) = glance(shared).await?;
            looks += 1;
            if scene.content() != content {
                content = scene.content();
                patience.moved = Some(Instant::now());
            }
            let meant = wanted.belongs(&scene, seen, before, trail.acted.is_some());
            if !meant && matches!(wanted, Wanted::Again(_)) {
                return Err(ELSEWHERE.to_string());
            }
            let leaving = is_leaving(&client, &scene, trail).await;
            let found = meant && wanted.on(&scene).is_some_and(|e| stays(e, leaving));
            let now = Instant::now();
            let arriving = leaving || scene.loading && (!picture_next || now - since < LOADING_BEFORE_PICTURE);
            let enough = picture_next && meant && !arriving;
            if found || enough || patience.over(now, arriving) {
                if !meant {
                    return Err(ELSEWHERE.to_string());
                }
                if leaving && !found {
                    return Err(STILL_LEAVING.to_string());
                }
                let scene = keep(shared, scene).await;
                let element = found.then(|| wanted.on(&scene).cloned()).flatten();
                return Ok(Sought { wm, scene, element });
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    }
    .await;
    trace::emit(
        "aim.waited",
        json!({
            "found": sought.as_ref().is_ok_and(|s| s.element.is_some()),
            "looks": looks,
            "followed_link": trail.leaving.is_some(),
            "ms": started.elapsed().as_millis() as u64,
            "error": sought.as_ref().err(),
        }),
    );
    sought
}

async fn is_leaving(client: &SceneClient, scene: &Scene, trail: &Trail) -> bool {
    match &trail.leaving {
        Some(link) => client.still_leaving(scene, link).await,
        None => false,
    }
}

/// The `wait` step. Neither the words nor what the page says go to the trace or into an error.
async fn wait_until(
    shared: &Arc<Mutex<SharedState>>,
    until: &Until,
    limit: Duration,
    trail: &Trail,
) -> Result<String, String> {
    let client = { shared.lock().await.scene_client.clone() };
    let started = Instant::now();
    // The last whole look, and whether it was at the intended window.
    let mut seen: Option<(Scene, bool)> = None;
    let looks = async {
        let mut calm: Option<(u64, Instant)> = None;
        let mut absent = 0;
        let mut start: Option<(WmState, String)> = None;
        loop {
            let (wm, scene) = glance(shared).await?;
            let (before, window) = start.get_or_insert_with(|| (wm, scene.window_id.clone()));
            // What comes next, a key or some text, goes to the window in front. The words that were
            // waited for tell a window that just opened from one that has nothing to do with it.
            let acted = trail.acted.is_some() || matches!(until, Until::Shows(_));
            let meant = is_meant(&scene.window_id, window, before, acted);
            let ready = meant && match until {
                Until::Shows(words) => client.shows(&scene, words).await,
                Until::Gone(words) => {
                    // A window between two pages describes nothing for a moment.
                    let gone = scene.is_described() && !client.shows(&scene, words).await;
                    absent = if gone { absent + 1 } else { 0 };
                    absent >= 2
                }
                Until::Calm => {
                    let arriving = scene.loading || is_leaving(&client, &scene, trail).await;
                    let (content, now) = (scene.content(), Instant::now());
                    let since = calm.filter(|(was, _)| *was == content && !arriving).map_or(now, |(_, at)| at);
                    calm = Some((content, since));
                    now - since >= WAIT_CALM
                }
            };
            seen = Some((scene, meant));
            if ready {
                return Ok::<(), String>(());
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    };
    // The limit holds in the middle of a look too: a long page takes seconds to read.
    let ended = unless_stopped(shared, tokio::time::timeout(limit, looks)).await;
    let seconds = started.elapsed().as_secs_f64();
    let (described, meant) = seen.as_ref().map_or((false, true), |(scene, meant)| (scene.is_described(), *meant));
    let blind = if described { "" } else { " (this window does not describe what it shows)" };
    let outcome = match (ended, until) {
        (Err(stopped), _) => Err(stopped),
        (Ok(Ok(Err(refused))), _) => Err(refused),
        (Ok(Ok(Ok(()))), Until::Shows(_)) => Ok(format!("waited {seconds:.1} s until it showed up")),
        (Ok(Ok(Ok(()))), Until::Gone(_)) => Ok(format!("waited {seconds:.1} s until it was gone")),
        (Ok(Ok(Ok(()))), Until::Calm) => Ok(format!("waited {seconds:.1} s until the page was ready")),
        (Ok(Err(_)), _) if !meant => Err(ELSEWHERE.to_string()),
        (Ok(Err(_)), Until::Shows(_)) => Err(format!("waited {seconds:.1} s and it did not show up{blind}")),
        (Ok(Err(_)), Until::Gone(_)) => Err(format!("waited {seconds:.1} s and it is still there{blind}")),
        (Ok(Err(_)), Until::Calm) => Ok(format!("waited {seconds:.1} s and the page is still changing")),
    };
    if let Some((scene, true)) = seen {
        keep(shared, scene).await;
    }
    trace::emit(
        "wait.done",
        json!({
            "for": match until { Until::Shows(_) => "shows", Until::Gone(_) => "gone", Until::Calm => "calm" },
            "ms": started.elapsed().as_millis() as u64,
            "error": outcome.as_ref().err(),
        }),
    );
    outcome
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
    hold_step_to(&scene.window_id)?;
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

/// Looks for the target on a picture of the window. By the time the answer comes the list may have
/// caught up, and then the list decides.
async fn aim_visually(
    shared: &Arc<Mutex<SharedState>>,
    scene: &Scene,
    description: &str,
    wm: &WmState,
) -> Result<Aimed, Missed> {
    let (config, aimer) = {
        let st = shared.lock().await;
        (st.config.clone(), st.aimer.clone())
    };
    let started = Instant::now();
    let window = focused_window(wm);
    let window_id = window.map(|w| w.id.clone());
    if let Some(id) = &window_id {
        hold_step_to(id).map_err(Missed::Final)?;
    }
    if private_tab(scene, &config) {
        return Err(Missed::Final("a private tab is open, so Dive does not look".into()));
    }
    let frame =
        capture_screen(wm, &config, window_id.as_deref(), Some(AIM_CAPTURE_DIM)).await.map_err(Missed::Final)?;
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
    let aim = aim.map_err(Missed::Final)?;
    let (ix, iy) = aim
        .point
        .ok_or_else(|| Missed::NotYet(format!("\"{description}\" is not visible on this window")))?;
    let x = f64::from(frame.logical_x)
        + ix * f64::from(frame.logical_width) / f64::from(frame.width.max(1));
    let y = f64::from(frame.logical_y)
        + iy * f64::from(frame.logical_height) / f64::from(frame.height.max(1));
    let wm = &fresh_wm(shared).await;
    let seen = scene;
    let scene = &read_scene(shared, wm).await;
    if !same_view(focused_window(wm), window) || !scene.is_page_of(seen) {
        return Err(Missed::NotYet("the window changed while it was looked at".into()));
    }
    if let Some(element) = scene.find_exact(description, None).cloned() {
        return aim_at_element(shared, scene, &element, wm, "name+late").await.map_err(Missed::Final);
    }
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

/// Whether a point found on a picture is still in the same place of the same window.
fn same_view(now: Option<&WmWindow>, was: Option<&WmWindow>) -> bool {
    let view = |w: &WmWindow| (w.id.clone(), w.x, w.y, w.width, w.height);
    now.map(view) == was.map(view)
}

async fn resolve(
    shared: &Arc<Mutex<SharedState>>,
    target: &Target,
    space: Option<&str>,
    trail: &Trail,
) -> Result<Aimed, String> {
    let started = Instant::now();
    let wm = fresh_wm(shared).await;
    let app = focused_window(&wm).map(|w| w.app_id.clone()).unwrap_or_default();
    // The picture, the look at the app and the scroll to the target all end with the user's stop.
    let outcome = unless_stopped(
        shared,
        tokio::time::timeout(MOST_PER_TARGET.min(trail.left()), async {
            hold_to_target(shared, target).await?;
            Box::pin(resolve_inner(shared, target, space, &wm, trail)).await
        }),
    )
    .await
    .and_then(|found| found.unwrap_or_else(|_| Err("it did not show up in time".into())));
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

/// Settles the window of the step before its target is looked for: the one the element was listed
/// in, or the one with the focus as the step began for a name, a description or a mark on a picture.
/// A plain point tells it by where it lands.
async fn hold_to_target(shared: &Arc<Mutex<SharedState>>, target: &Target) -> Result<(), String> {
    if let Some(id) = target.element.filter(|id| *id <= MARK_BASE) {
        let client = { shared.lock().await.scene_client.clone() };
        if let Some((scene, element)) = client.lookup(id).await
            && target.name.as_ref().is_none_or(|name| element.is_called(name))
        {
            return hold_step_to(&scene.window_id);
        }
    }
    if target.element.is_some() || target.text.is_some() { hold_step_to_focus() } else { Ok(()) }
}

async fn resolve_inner(
    shared: &Arc<Mutex<SharedState>>,
    target: &Target,
    space: Option<&str>,
    wm: &WmState,
    trail: &Trail,
) -> Result<Aimed, String> {
    let since = Instant::now();
    let client = { shared.lock().await.scene_client.clone() };
    // A page on its way out gets no click, however the target was named.
    let leaving = trail.leaving.is_some()
        && is_leaving(&client, &*scene_for_lookup(shared, wm).await, trail).await;
    if leaving && (target.element.is_some_and(|id| id > MARK_BASE) || target.element.is_none() && target.text.is_none()) {
        // A mark of a picture or a point: nothing says that it is not in the page.
        return Err(STILL_LEAVING.into());
    }
    if let Some(id) = target.element.filter(|id| *id > MARK_BASE) {
        let window = focused_window(wm).map(|w| w.id.as_str());
        if let Some(window) = window {
            hold_step_to(window)?;
        }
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
                if leaving && scene.find_by_name(name).is_some_and(|e| !stays(e, leaving)) {
                    return Err(STILL_LEAVING.into());
                }
                let Some(meant) = scene.find_by_name(name).cloned() else {
                    return Err(format!(
                        "element {id} is \"{}\", not \"{name}\". Choose again from the list",
                        element.name
                    ));
                };
                return aim_at_element(shared, &scene, &meant, wm, "element+renamed").await;
            }
            // The page it was listed on is on its way out.
            Some((_, element)) if !stays(&element, leaving) => {
                return Err(STILL_LEAVING.into());
            }
            Some((scene, element)) => {
                match aim_at_element(shared, &scene, &element, wm, "element").await {
                    Ok(aimed) => return Ok(aimed),
                    Err(err) if err.contains("covered") || err.contains("closed") => return Err(err),
                    Err(err) => {
                        // The page re-rendered: the same label usually exists as a new object.
                        let sought = seek(shared, Wanted::Again(&element), &scene, wm, trail, false, since).await?;
                        let Some(again) = sought.element else {
                            return Err(err);
                        };
                        return aim_at_element(shared, &sought.scene, &again, &sought.wm, "element+relocated").await;
                    }
                }
            }
            None if target.text.is_none() => {
                // An id from an older screen: the same name on this one is what was meant.
                if let Some(name) = &target.name {
                    let scene = scene_for_lookup(shared, wm).await;
                    if let Some(meant) = scene.find_by_name(name).cloned() {
                        if !stays(&meant, leaving) {
                            return Err(STILL_LEAVING.into());
                        }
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
        if let Some(element) = scene.find_by_name(text).filter(|e| stays(e, leaving)).cloned() {
            match aim_at_element(shared, &scene, &element, wm, "name").await {
                Err(err) if !err.contains("covered") => {
                    log::debug!("name match failed ({err}); reading the list again");
                }
                other => return other,
            }
        }
        // The list may be older than the page: it is read again before a picture is asked for.
        let first = seek(shared, Wanted::Named(text), &scene, wm, trail, true, since).await?;
        if let Some(element) = &first.element {
            match aim_at_element(shared, &first.scene, element, &first.wm, "name+reread").await {
                Err(err) if !err.contains("covered") => {
                    log::debug!("name match failed again ({err}); trying vision");
                }
                other => return other,
            }
        }
        let missed = match aim_visually(shared, &first.scene, text, &first.wm).await {
            Ok(aimed) => return Ok(aimed),
            Err(Missed::Final(err)) => return Err(err),
            Err(Missed::NotYet(err)) => err,
        };
        let last = seek(shared, Wanted::Named(text), &first.scene, &first.wm, trail, false, since).await?;
        if let Some(element) = &last.element {
            return aim_at_element(shared, &last.scene, element, &last.wm, "name+waited").await;
        }
        // Another picture only of another screen.
        if last.scene.content() == first.scene.content() {
            return Err(missed);
        }
        return aim_visually(shared, &last.scene, text, &last.wm).await.map_err(|missed| match missed {
            Missed::NotYet(err) | Missed::Final(err) => err,
        });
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
    let task = task_gen(shared).await;
    let mut st = shared.lock().await;
    if !st.may_act(task) {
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

/// Clicks an aimed target.
async fn press(
    shared: &Arc<Mutex<SharedState>>,
    aimed: &Aimed,
    button: DiveMouseButton,
    count: u8,
) -> Result<(), String> {
    send(shared, &[click_op(aimed.point, button, count)]).await
}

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
    send(shared, &first).await?;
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
        send(shared, &[select_all(), typing()]).await?;
    };
    let error = shown.as_deref().filter(|s| !holds_text(s, text, replace)).map(|s| not_shown(&element.name, s));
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

/// The error when a field does not hold what was typed. What it shows is not repeated: it may be
/// what was typed, or a secret of its own, and the error goes to the model and the trace.
fn not_shown(field: &str, shown: &str) -> String {
    format!(
        "\"{field}\" does not show the requested text ({} characters there); Enter was not pressed",
        shown.chars().count()
    )
}

/// The address bar takes only addresses. The text is not repeated (R2-B7).
const ADDRESS_BAR_ONLY: &str = "the address bar only takes the address of a site, like mercadolivre.com.br, \
     and that text is not one. To search, use the search field of the site";

/// The text field that got the keyboard after a click on something that is not one: the label of a
/// field, or a point the visual specialist found.
async fn field_after_click(shared: &Arc<Mutex<SharedState>>) -> Option<Element> {
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    loop {
        let wm = fresh_wm(shared).await;
        let scene = read_scene(shared, &wm).await;
        if scene.elements.is_empty() {
            // No tree to ask: give the app time to move the focus.
            tokio::time::sleep(Duration::from_millis(140)).await;
            return None;
        }
        if let Some(field) = scene.focused_field() {
            return Some(field.clone());
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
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
    if actor == Actor::Voice
        && let Some(err) = steps.iter().find_map(|step| match step {
            Step::Keys { keys } => shortcut(keys),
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

    // Where a step without a target of its own goes: the window in front as the batch began, and then
    // the one the batch itself clicked or typed in. Never one that came up in between.
    let wm = fresh_wm(shared).await;
    let mut front = focused_id(&wm).map(String::from);
    let before = scene_for_lookup(shared, &wm).await;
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
    let deadline = (actor == Actor::Voice).then(|| Instant::now() + MOST_PER_BATCH);
    let mut trail = Trail { deadline, ..Trail::default() };
    let mut now = Arc::clone(&before);
    let mut expect = Expect::Little;
    let mut last_step = 0;
    for (i, step) in steps.iter().enumerate() {
        // The user talked: what they say now decides the next step.
        // The first step too: a stop can come while the screen is read.
        if shared.lock().await.halt.load(Ordering::Acquire) != halted_before {
            report.error = Some("stopped before this step: the user spoke or took the controls back".into());
            trace::emit("action.halted", json!({ "done": report.done.len(), "left": steps.len() - i }));
            break;
        }
        if trail.left().is_zero() {
            report.error = Some(BATCH_OVER.into());
            trace::emit("action.late", json!({ "done": report.done.len(), "left": steps.len() - i }));
            break;
        }
        last_step = i;
        trail.more = i + 1 < steps.len();
        let held = front.clone().filter(|_| !aims(step));
        if held.is_none() && matches!(step, Step::Type { .. } | Step::Keys { .. } | Step::Scroll { .. }) && !aims(step) {
            report.error = Some("refused: no window had the focus when this began".into());
            break;
        }
        let (ran, window) =
            in_step(shared, held, run_step(shared, step, reason.as_deref(), space, actor, &mut trail)).await;
        if takes_the_keyboard(step) {
            front = window.or(front);
        } else if ran.is_ok() && matches!(step, Step::Wait { .. }) {
            // It was at the window that was waited for, which may have opened meanwhile.
            let client = { shared.lock().await.scene_client.clone() };
            front = client.latest().await.map(|s| s.window_id.clone()).filter(|id| !id.is_empty()).or(front);
        }
        match ran {
            Ok(line) => report.done.push(line),
            Err(err) => {
                report.error = Some(err);
                break;
            }
        }
        expect = expectation(step, trail.click.as_ref());
        if matches!(step, Step::Click { .. } | Step::Type { .. } | Step::Keys { .. }) {
            trail.acted = Some(Instant::now());
        }
        // The next target may be on the page that this click opens.
        if changes_page(step) && steps.get(i + 1).is_some_and(looks_for_something) {
            now = settle(shared, &now, expect).await.unwrap_or(now);
        }
    }
    let cache = { shared.lock().await.screen_cache.clone() };
    cache.invalidate().await;

    let waited = matches!(steps.get(last_step), Some(Step::Wait { .. }));
    let looked = if waited {
        // It ended with a look at the window, and nothing was done since.
        unless_stopped(shared, async { scene_for_lookup(shared, &fresh_wm(shared).await).await }).await.ok()
    } else {
        settle(shared, &now, expect).await
    };
    let stopped = looked.is_none();
    let after = looked.unwrap_or(now);
    trace::emit("scene.built", scene_event(&after, "after_action"));
    let mut changed = after.change_since(&before);
    if stopped {
        changed = "unknown: it was stopped before looking at the result".into();
    } else if expect == Expect::Page && report.ok() && after.content() == before.content() {
        changed = "NOTHING happened after Enter, so the search or form was probably not sent".into();
    }
    trace::emit("action.effect", json!({ "intent": intent, "changed": changed, "title": after.title }));
    let mut st = shared.lock().await;
    if actor == Actor::Voice {
        st.before_action = Some((before, Instant::now()));
    }
    // A wait in vain undoes nothing of what ran before it, and what comes after it did not run.
    let in_vain = waited && report.error.is_some();
    if in_vain {
        intent.truncate(last_step);
    }
    let batch = LastBatch { intent, screen: after.signature(), error: report.error.clone() };
    st.guard(actor).record(batch, in_vain);
    drop(st);
    report.changed = Some(changed);
    report.scene = Some(after);
    report
}

/// Whether a click landed on the address bar of a browser: a field of the window, not of the page.
async fn in_address_bar(shared: &Arc<Mutex<SharedState>>, aimed: &Aimed) -> bool {
    let app = {
        let st = shared.lock().await;
        // The window the element is in, not one that came to the front since.
        let held = step_window().and_then(|id| st.wm_state.windows.iter().find(|w| w.id == id));
        held.or_else(|| focused_window(&st.wm_state)).map(|w| w.app_id.clone()).unwrap_or_default()
    };
    is_browser(&app) && aimed.element.as_ref().is_some_and(|e| e.is_editable() && e.page.is_none())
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

/// Whether a step says itself where it goes.
fn aims(step: &Step) -> bool {
    match step {
        Step::Click { at, .. } | Step::Hover { at } | Step::Scroll { at, .. } | Step::Type { at, .. } => !at.is_empty(),
        Step::Keys { .. } | Step::Wait { .. } => false,
    }
}

/// Whether the keyboard is, after a step, in the window that step was for.
fn takes_the_keyboard(step: &Step) -> bool {
    matches!(step, Step::Click { .. } | Step::Type { .. } | Step::Keys { .. })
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
        Step::Keys { .. } | Step::Wait { .. } => false,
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
        Step::Type { at, submit, .. } => format!("type submit={submit} {}", name(at).await),
        Step::Keys { keys } => format!("keys {}", keys.join("+")),
        // The words may be what a page says, and this goes to the trace.
        Step::Wait { until: Until::Shows(words), .. } => format!("wait for {} characters", words.chars().count()),
        Step::Wait { until: Until::Gone(words), .. } => format!("wait without {} characters", words.chars().count()),
        Step::Wait { until: Until::Calm, .. } => "wait until calm".into(),
    }
}

/// Whether a click on a link takes this page away. The middle button opens a tab, the right one a menu.
fn opens_here(button: DiveMouseButton) -> bool {
    button == DiveMouseButton::Left
}

/// Where the link about to be clicked goes, when it goes to another page.
async fn link_ahead(shared: &Arc<Mutex<SharedState>>, aimed: &Aimed) -> Option<Leaving> {
    let link = aimed.element.as_ref().filter(|e| e.role == "link")?;
    let client = { shared.lock().await.scene_client.clone() };
    let (scene, _) = client.lookup(link.id).await?;
    client.leads_away(&scene, link).await
}

async fn run_step(
    shared: &Arc<Mutex<SharedState>>,
    step: &Step,
    reason: Option<&str>,
    space: Option<&str>,
    actor: Actor,
    trail: &mut Trail,
) -> Result<String, String> {
    let name_of = |aimed: &Aimed, at: &Target| {
        aimed.element.as_ref().map_or_else(|| at.label(), |e| e.name.clone())
    };
    match step {
        Step::Click { at, button, count } => {
            let aimed = resolve(shared, at, space, trail).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), true).await;
            let leaving = if trail.more && opens_here(*button) { link_ahead(shared, &aimed).await } else { None };
            press(shared, &aimed, *button, *count).await?;
            trail.leaving = leaving;
            trail.click = Some(aimed);
            Ok(format!("clicked \"{name}\""))
        }
        Step::Hover { at } => {
            let aimed = resolve(shared, at, space, trail).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), false).await;
            let (x, y) = aimed.point;
            send(shared, &[DiveInputOp::PointerMoveAbs { x, y }]).await?;
            Ok(format!("pointed at \"{name}\""))
        }
        Step::Scroll { at, reach, pace } => {
            let point = if at.is_empty() {
                // The window of the step, which may not be the one in front any more.
                let held = step_window();
                let st = shared.lock().await;
                st.wm_state.windows.iter().find(|w| Some(&w.id) == held.as_ref()).map(|w| {
                    (
                        f64::from(w.x) + f64::from(w.width) * 0.5,
                        f64::from(w.y) + f64::from(w.height) * 0.55,
                    )
                })
            } else {
                Some(resolve(shared, at, space, trail).await?.point)
            };
            let (x, y) = point.ok_or("the window to scroll is gone, or no window had the focus")?;
            show_cursor(shared, (x, y), reason.unwrap_or("Scroll"), false).await;
            Box::pin(glide::scroll(shared, (x, y), *reach, *pace)).await
        }
        Step::Type { at, text, submit } => {
            if !at.is_empty() {
                let aimed = resolve(shared, at, space, trail).await?;
                if actor == Actor::Voice && !is_address(text) && in_address_bar(shared, &aimed).await {
                    return Err(ADDRESS_BAR_ONLY.into());
                }
                show_cursor(shared, aimed.point, reason.unwrap_or("Typing"), true).await;
                press(shared, &aimed, DiveMouseButton::Left, 1).await?;
                trail.leaving = None;
                trail.click = Some(aimed);
            }
            let typing = DiveInputOp::TypeText { text: text.clone() };
            let enter = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
            let clicked = trail.click.as_ref().and_then(|aimed| aimed.element.clone());
            let field = match clicked.filter(Element::is_editable) {
                Some(field) => Some(field),
                None => field_after_click(shared).await,
            };
            let Some(element) = field else {
                let ops = if *submit { vec![typing, enter] } else { vec![typing] };
                send(shared, &ops).await?;
                trace::emit("focus.checked", json!({ "element": null, "focused": false }));
                // Announced as done, this was a search in a list of categories.
                return Ok(format!("{}, but no known text field had the keyboard: check with dive_look", typed_line(*submit)));
            };
            ensure_focus(shared, &element).await?;
            type_into(shared, &element, text).await?;
            if *submit {
                send(shared, &[enter]).await?;
            }
            Ok(typed_line(*submit))
        }
        Step::Keys { keys } => {
            send(shared, &[DiveInputOp::KeyCombo { keys: keys.clone() }]).await?;
            Ok(format!("pressed {}", keys.join("+")))
        }
        Step::Wait { until, limit } => {
            let started = Instant::now();
            // The keyboard may be in another field by the end: what is typed next asks where it is.
            trail.click = None;
            let limit = (*limit).min(WAITS_PER_BATCH.saturating_sub(trail.waited)).min(trail.left());
            if limit.is_zero() {
                return Err(WAITS_OVER.into());
            }
            let outcome = wait_until(shared, until, limit, trail).await;
            trail.waited += started.elapsed();
            outcome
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
            guard.record(failed(i, Some("covered by a dialog")), false);
        }
        let refusal = guard.admit(&["click something else".to_string()], 7).unwrap_err();
        assert!(refusal.contains("stopped") && refusal.contains("covered by a dialog"));
        // One success in between means it is getting somewhere.
        guard.record(failed(9, None), false);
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

    #[test]
    fn a_wait_has_a_condition_and_a_limit() {
        let wait = |raw: Value| parse_step(&raw).unwrap();
        let shows = |words: &str, limit: f64| Step::Wait {
            until: Until::Shows(words.into()),
            limit: Duration::from_secs_f64(limit),
        };
        assert_eq!(wait(json!({"type": "wait", "for": "Go!", "seconds": 15})), shows("Go!", 15.0));
        assert_eq!(wait(json!({"type": "wait", "for": "Go!", "seconds": 9999})), shows("Go!", 30.0));
        assert_eq!(wait(json!({"type": "wait", "for": "Go!", "seconds": "NaN"})), shows("Go!", 10.0));
        assert_eq!(wait(json!({"type": "wait", "for": "Go!", "seconds": -3})), shows("Go!", 0.1));
        assert!(matches!(wait(json!({"type": "wait", "gone": "Loading"})), Step::Wait { until: Until::Gone(_), .. }));
        assert!(matches!(wait(json!({"type": "wait"})), Step::Wait { until: Until::Calm, .. }));
        assert!(parse_step(&json!({"type": "wait", "for": "a", "gone": "b"})).is_err());
    }

    #[test]
    fn patience_is_long_only_while_something_moves_or_loads() {
        let started = Instant::now();
        let at = |ms: u64| started + Duration::from_millis(ms);
        let still = Patience { started, moved: None };
        assert!(!still.over(at(600), false) && still.over(at(700), false), "a still window is given up soon");
        assert!(!still.over(at(11_000), true) && still.over(at(12_000), true), "a page on its way gets longer");
        let moving = Patience { started, moved: Some(at(3000)) };
        assert!(!moving.over(at(5400), false) && moving.over(at(5500), false));
        // A page with a clock changes at every look and is given up all the same.
        assert!(Patience { started, moved: Some(at(7990)) }.over(at(8000), false));
    }

    #[test]
    fn a_point_on_a_picture_dies_with_the_view_it_was_taken_of() {
        let window = |id: &str, x: i32| WmWindow { id: id.into(), x, width: 500, height: 500, ..WmWindow::default() };
        let was = window("1", 0);
        assert!(same_view(Some(&window("1", 0)), Some(&was)));
        assert!(!same_view(Some(&window("2", 0)), Some(&was)), "another window");
        assert!(!same_view(Some(&window("1", 40)), Some(&was)), "moved");
        assert!(!same_view(None, Some(&was)));
    }

    #[test]
    fn a_wait_does_not_follow_the_user_to_another_window() {
        let windows = ["1", "2"].map(|id| WmWindow { id: id.into(), ..WmWindow::default() });
        let before = WmState { windows: windows.to_vec(), ..WmState::default() };
        assert!(is_meant("1", "1", &before, false));
        assert!(!is_meant("2", "1", &before, false) && !is_meant("2", "1", &before, true), "it was there already");
        assert!(is_meant("3", "1", &before, true), "a step of the batch opened it");
        assert!(!is_meant("3", "1", &before, false), "it opened by itself");
        assert!(!is_meant("", "1", &before, true), "no window in front");
        assert!(!is_meant("", "", &before, false) && !is_meant("", "", &before, true));
    }

    /// A Dive in Act mode without compositor, screen or accessibility: every wait runs to its limit.
    fn nowhere() -> Arc<Mutex<SharedState>> {
        let (events, _) = tokio::sync::broadcast::channel(16);
        let mut st = SharedState::new(DiveConfig::default(), events);
        let none = std::env::temp_dir().join(format!("lume-dived-test-{}-nowhere.sock", std::process::id()));
        st.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(none);
        st.status.mode = DiveMode::Act;
        st.config.enabled = true;
        st.wm_state = WmState {
            windows: vec![WmWindow {
                id: "1".into(),
                app_id: "firefox".into(),
                // A program that can be looked up, or no input would be sent to it anyway.
                pid: std::process::id(),
                focused: true,
                ..WmWindow::default()
            }],
            focused_window: Some("1".into()),
            ..WmState::default()
        };
        Arc::new(Mutex::new(st))
    }

    #[tokio::test]
    async fn the_users_stop_ends_a_wait_at_once_and_nothing_runs_after_it() {
        // Esc twice and the screen lock both arrive as a new generation of `halt`.
        for wait in [json!({"type": "wait", "for": "never", "seconds": 30}), json!({"type": "wait", "gone": "x", "seconds": 30})] {
            let shared = nowhere();
            let user = Arc::clone(&shared);
            let stopped_at = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                user.lock().await.halt.fetch_add(1, Ordering::AcqRel);
                Instant::now()
            });
            let steps = [wait, json!({"type": "key", "key": "Return"})];
            let report = run_steps(&shared, &steps, None, None, Actor::Agent).await;
            let late = stopped_at.await.unwrap().elapsed();
            assert_eq!(report.error.as_deref(), Some(STOPPED_WAITING));
            assert!(report.done.is_empty(), "{:?}", report.done);
            // The last look of the batch included.
            assert!(late < Duration::from_millis(700), "{late:?}");
        }
    }

    #[tokio::test]
    async fn the_users_stop_ends_the_search_for_a_target() {
        let shared = nowhere();
        let started = Instant::now();
        let found = as_task(&shared, async {
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
            let trail = Trail { acted: Some(Instant::now()), ..Trail::default() };
            {
                let target = Target { text: Some("Pegar cupom".into()), ..Target::default() };
                resolve(&shared, &target, None, &trail).await.map(|_| ())
            }
        })
        .await;
        assert_eq!(found, Err(STOPPED_WAITING.to_string()));
        assert!(started.elapsed() < Duration::from_millis(200));
    }

    #[tokio::test]
    async fn a_wait_ends_at_its_limit_and_tells_nothing_of_the_page() {
        let shared = nowhere();
        let started = Instant::now();
        let steps = [json!({"type": "wait", "for": "hunter2", "seconds": 0.5})];
        let report = run_steps(&shared, &steps, None, None, Actor::Agent).await;
        let error = report.error.unwrap();
        assert!(error.contains("did not show up") && !error.contains("hunter2"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
        let step = parse_step(&steps[0]).unwrap();
        assert!(!describe(&shared, &step).await.contains("hunter2"), "the intent goes to the trace");
        // A window that describes nothing is not proof that something is gone.
        let gone = [json!({"type": "wait", "gone": "Loading", "seconds": 0.3})];
        assert!(run_steps(&shared, &gone, None, None, Actor::Agent).await.error.is_some());
    }

    #[test]
    fn a_wait_does_not_make_a_repeated_click_a_new_one() {
        let batch = |steps: &[&str]| steps.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ran = |steps: &[&str], error: Option<&str>| LastBatch {
            intent: batch(steps),
            screen: 42,
            error: error.map(String::from),
        };
        let mut guard = TurnGuard::default();
        guard.record(ran(&["click Enviar"], None), false);
        assert!(guard.admit(&batch(&["wait until calm"]), 42).is_ok());
        guard.record(ran(&["wait until calm"], None), false);
        assert!(guard.admit(&batch(&["wait until calm"]), 42).is_ok(), "waiting again is fine");
        assert!(guard.admit(&batch(&["click Enviar"]), 42).unwrap_err().contains("already done"));
        assert!(guard.admit(&batch(&["wait until calm", "click Enviar"]), 42).is_err());
        assert!(guard.admit(&batch(&["click Enviar", "wait for 3 characters"]), 42).is_err());
        assert!(guard.admit(&batch(&["click Enviar"]), 43).is_ok(), "the screen answered");

        // A good wait is no progress, and a bad one counts.
        let mut guard = TurnGuard::default();
        guard.record(ran(&["click A"], Some("covered by a dialog")), false);
        guard.record(ran(&["click B"], Some("covered by a dialog")), false);
        guard.record(ran(&["wait until calm"], None), false);
        assert!(guard.admit(&batch(&["click C"]), 42).is_ok());
        guard.record(ran(&["wait for 3 characters"], Some("it did not show up")), true);
        assert!(guard.admit(&batch(&["click C"]), 42).unwrap_err().contains("did not show up"));
    }

    /// A `lume-comp` whose screen is locked for the first `locked` of its life. Counts the inputs.
    fn lockable_comp(name: &str, locked: Duration) -> (std::path::PathBuf, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = std::env::temp_dir().join(format!("lume-dived-test-{}-{name}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let inputs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (count, born) = (Arc::clone(&inputs), Instant::now());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let count = Arc::clone(&count);
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let op: Value = serde_json::from_str(&line).unwrap();
                        let reply = match op["op"].as_str() {
                            Some("dive_acquire") if born.elapsed() < locked => {
                                json!({ "ok": false, "error": "refused: session locked" })
                            }
                            Some("dive_acquire") => json!({ "ok": true, "lease_id": 1, "features": ["pinned_target"] }),
                            Some("dive_input") => {
                                count.fetch_add(1, Ordering::AcqRel);
                                json!({ "ok": true })
                            }
                            _ => json!({ "ok": false, "error": "not here" }),
                        };
                        if write.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (path, inputs)
    }

    #[tokio::test]
    async fn a_wait_on_a_locked_screen_ends_and_does_not_act_when_it_is_unlocked() {
        let (sock, inputs) = lockable_comp("locked-wait", Duration::from_millis(400));
        let shared = nowhere();
        shared.lock().await.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(&sock);
        let started = Instant::now();
        // Calm comes 0.7 s in, when the screen is unlocked again.
        let steps = [json!({ "type": "wait", "seconds": 3 }), json!({ "type": "key", "key": "Return" })];
        let report = run_steps(&shared, &steps, None, None, Actor::Agent).await;
        assert!(report.error.as_deref().is_some_and(|e| e.contains("session locked")), "{report:?}");
        assert!(report.done.is_empty() && started.elapsed() < Duration::from_millis(1000));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(inputs.load(Ordering::Acquire), 0, "nothing reached the screen after the unlock");
        // The same key does get there on an unlocked screen.
        let report = run_steps(&shared, &steps[1..], None, None, Actor::Agent).await;
        assert_eq!((report.error, inputs.load(Ordering::Acquire)), (None, 1));
    }

    #[tokio::test]
    async fn an_off_dive_does_not_even_wait() {
        let shared = nowhere();
        shared.lock().await.config.enabled = false;
        let started = Instant::now();
        let report = run_steps(&shared, &[json!({ "type": "wait", "seconds": 2 })], None, None, Actor::Voice).await;
        assert_eq!(report.error.as_deref(), Some(DIVE_OFF));
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[tokio::test]
    async fn after_a_stop_nothing_is_looked_at_and_no_cursor_is_drawn() {
        let shared = nowhere();
        as_task(&shared, async {
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
            let started = Instant::now();
            settle(&shared, &Scene::blank(""), Expect::Window).await;
            assert!(started.elapsed() < Duration::from_millis(50), "{:?}", started.elapsed());
            show_cursor(&shared, (5.0, 5.0), "Enviar", true).await;
            assert!(shared.lock().await.overlays.is_empty());
            // Work that was ready to go is not even started.
            let mut ran = false;
            assert!(unless_stopped(&shared, async { ran = true }).await.is_err());
            assert!(!ran);
        })
        .await;
    }

    #[tokio::test]
    async fn a_wait_without_a_window_in_front_is_not_ready() {
        let shared = nowhere();
        shared.lock().await.wm_state = WmState::default();
        let report = run_steps(&shared, &[json!({ "type": "wait", "seconds": 1 })], None, None, Actor::Agent).await;
        assert_eq!(report.error.as_deref(), Some(ELSEWHERE));
        // A sensitive one is not read, so it cannot be ready either.
        let shared = nowhere();
        shared.lock().await.wm_state.windows[0].app_id = "1password".into();
        let ready = wait_until(&shared, &Until::Calm, Duration::from_secs(1), &Trail::default()).await;
        assert_eq!(ready, Err(ELSEWHERE.to_string()));
    }

    #[tokio::test]
    async fn the_waits_of_a_batch_share_one_limit() {
        let shared = nowhere();
        let mut trail = Trail { waited: WAITS_PER_BATCH - Duration::from_millis(300), ..Trail::default() };
        let never = Step::Wait { until: Until::Shows("never".into()), limit: Duration::from_secs(20) };
        let started = Instant::now();
        assert!(run_step(&shared, &never, None, None, Actor::Agent, &mut trail).await.is_err());
        assert!(run_step(&shared, &never, None, None, Actor::Agent, &mut trail).await.is_err());
        assert!(started.elapsed() < Duration::from_millis(900), "{:?}", started.elapsed());
    }

    #[test]
    fn an_absent_target_has_one_budget_for_all_its_looks() {
        let began = Instant::now();
        let at = |ms: u64| began + Duration::from_millis(ms);
        // The second search, after the picture, goes on with the time of the first.
        let second = Patience { started: began, moved: Some(at(0)) };
        assert!(second.over(at(12_100), true) && second.over(at(8000), false));
        assert!(MOST_LOADING < MOST_PER_TARGET);
        // The last step begins before the limit and its looks end with it. What is left is for the
        // looks at the result.
        assert!(MOST_PER_BATCH + Duration::from_secs(10) < Duration::from_secs(60), "a quick step has 60 s");
    }

    #[tokio::test]
    async fn a_failed_wait_leaves_the_click_before_it_done() {
        let mut guard = TurnGuard::default();
        let click = vec!["click Enviar".to_string()];
        let batch = LastBatch { intent: click.clone(), screen: 7, error: Some("it did not show up".into()) };
        guard.record(batch, true);
        let refusal = guard.admit(&click, 7).unwrap_err();
        assert!(refusal.contains("already done") && !refusal.contains("NOT done"), "{refusal}");
    }

    #[test]
    fn an_old_id_never_moves_to_another_page_or_window() {
        let seen = Scene::listing("1", "/a", &[("Confirmar", true)]);
        let id = &seen.elements[0];
        let wm = WmState { windows: vec![WmWindow { id: "1".into(), ..WmWindow::default() }], ..WmState::default() };
        let again = Scene::listing("1", "/a", &[("Confirmar", true)]);
        let next_page = Scene::listing("1", "/b", &[("Confirmar", true)]);
        let new_window = Scene::listing("2", "/a", &[("Confirmar", true)]);
        // The batch clicked something before: a name may go on, an id may not.
        for (now, name, old_id) in [(&again, true, true), (&next_page, true, false), (&new_window, true, false)] {
            assert_eq!(Wanted::Named("Confirmar").belongs(now, &seen, &wm, true), name);
            assert_eq!(Wanted::Again(id).belongs(now, &seen, &wm, true), old_id);
        }
        assert!(!Wanted::Named("Confirmar").belongs(&next_page, &seen, &wm, false));
    }

    #[test]
    fn nothing_is_clicked_on_a_page_that_is_leaving() {
        let scene = Scene::listing("1", "/a", &[("Continuar", true), ("Outra aba", false)]);
        assert!(stays(&scene.elements[0], false) && !stays(&scene.elements[0], true));
        assert!(stays(&scene.elements[1], true), "the tab of the window is not part of the page");
    }

    #[tokio::test]
    async fn a_leaving_page_gets_no_click_by_mark_point_or_old_id() {
        let shared = nowhere();
        let page = Scene::listing("1", "/a", &[("Continuar", true)]);
        let trail = Trail { leaving: Some(Leaving::of(&page)), acted: Some(Instant::now()), ..Trail::default() };
        let client = { shared.lock().await.scene_client.clone() };
        let point = Target { point: Some((5.0, 5.0)), ..Target::default() };
        let mark = Target { element: Some(MARK_BASE + 1), ..Target::default() };
        for target in [&point, &mark] {
            let refused = resolve(&shared, target, Some("global"), &trail).await;
            assert_eq!(refused.map(|_| ()), Err(STILL_LEAVING.to_string()), "{target:?}");
        }
        // The list as it is on screen: ids forgotten, or with the name of another element.
        let listed = keep(&shared, page).await;
        let id = listed.elements[0].id;
        let gone = Target { element: Some(7), name: Some("Continuar".into()), ..Target::default() };
        let other = client.remember(Scene::listing("1", "/a", &[("Voltar", true), ("Continuar", true)])).await;
        let renamed = Target { element: Some(other.elements[0].id), name: Some("Continuar".into()), ..Target::default() };
        let plain = Target { element: Some(id), ..Target::default() };
        for target in [&gone, &renamed, &plain] {
            let refused = resolve(&shared, target, None, &trail).await;
            assert_eq!(refused.map(|_| ()), Err(STILL_LEAVING.to_string()), "{target:?}");
        }
        assert!(resolve(&shared, &point, Some("global"), &Trail::default()).await.is_ok(), "nothing is leaving");
    }

    #[tokio::test]
    async fn typing_after_a_wait_does_not_go_back_to_the_field_before_it() {
        let shared = nowhere();
        let mut field = Scene::listing("1", "/a", &[("Campo A", true)]).elements[0].clone();
        field.role = "entry";
        let clicked = Aimed { point: (1.0, 1.0), element: Some(field), method: "name".into(), hit_test: "pass" };
        let mut trail = Trail { click: Some(clicked), ..Trail::default() };
        let wait = Step::Wait { until: Until::Calm, limit: Duration::from_secs(3) };
        run_step(&shared, &wait, None, None, Actor::Agent, &mut trail).await.unwrap();
        assert!(trail.click.is_none(), "the field is asked for again");
    }

    #[test]
    fn only_the_left_button_leaves_the_page() {
        assert!(opens_here(DiveMouseButton::Left));
        assert!(!opens_here(DiveMouseButton::Middle) && !opens_here(DiveMouseButton::Right));
    }

    #[tokio::test]
    async fn a_batch_without_time_left_says_so_instead_of_waiting_blindly() {
        let shared = nowhere();
        let calm = Step::Wait { until: Until::Calm, limit: Duration::from_secs(5) };
        let mut spent = Trail { waited: WAITS_PER_BATCH, ..Trail::default() };
        let mut late = Trail { deadline: Some(Instant::now()), ..Trail::default() };
        for trail in [&mut spent, &mut late] {
            let outcome = run_step(&shared, &calm, None, None, Actor::Voice, trail).await;
            assert_eq!(outcome, Err(WAITS_OVER.to_string()));
        }
        // A target does not outlive the batch either.
        let trail = Trail { deadline: Some(Instant::now() + Duration::from_millis(200)), acted: Some(Instant::now()), ..Trail::default() };
        let target = Target { text: Some("nunca".into()), ..Target::default() };
        let started = Instant::now();
        assert!(resolve(&shared, &target, None, &trail).await.is_err());
        assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
    }
}
