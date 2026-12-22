// SPDX-License-Identifier: GPL-3.0-or-later
//! Turns "click the search box and type X" into verified input.
//!
//! Every pointer step goes through the same pipeline, and every stage is traced:
//! 1. **resolve** the target: scene element id → exact name → visual specialist → raw point
//! 2. **re-check** it live: moved? scrolled away? covered by something?
//! 3. **act** through `lume-comp`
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
use lume_wm::{DiveInputOp, DiveMode, DiveMouseButton, WmState, WmWindow};
use lume_dive_core::config::DiveConfig;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::brake::{Action, Brake, Touch};
use crate::capture::{CapturedFrame, capture_screen};
use crate::daemon::{DIVE_OFF, STOPPED, SharedState, as_task, dispatch_ops, remap_point, task_gen, update_wm_state};
use crate::glide::{self, Pace, Reach};
use crate::look::MARK_BASE;
use crate::scene::{Element, Scene, scene_event};
use crate::times::{self, Part};
use crate::trace;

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
/// The same after Enter, which a page takes at once or not at all: a slow answer is waited for anyway.
const FIRST_LOOK_AFTER_ENTER: Duration = Duration::from_millis(120);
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

pub(crate) async fn fresh_wm(shared: &Arc<Mutex<SharedState>>) -> WmState {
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
    scene_of(shared, &wm, trigger).await
}

/// The same for windows that were read already.
pub(crate) async fn scene_of(shared: &Arc<Mutex<SharedState>>, wm: &WmState, trigger: &str) -> Arc<Scene> {
    let scene = read_scene(shared, wm).await;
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
    let after = settle(shared, before, Expect::Window, None).await;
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

/// An Enter that ended a text, and the screen right before it: what the typing itself brought up, such as
/// suggestions, is no answer to the Enter.
#[derive(Debug)]
struct Entered {
    before: Arc<Scene>,
    /// The field and what it held. `None` for a password, which is never read.
    field: Option<(Element, String)>,
    /// The field gave the text away: whoever sends a message sees this, and no element may change.
    emptied: bool,
}

impl Entered {
    /// Whether something came up that answers the Enter. Suggestions come up by themselves, and the ones that
    /// close say nothing: a slow search closes them at once and answers later.
    fn answered_by(&self, now: &Scene) -> bool {
        let text = self.field.as_ref().map(|(_, text)| text.trim().to_lowercase()).unwrap_or_default();
        now.appeared_since(&self.before).iter().any(|e| {
            !matches!(e.role, "item" | "menuitem" | "menu")
                && !e.is_editable()
                && (text.is_empty() || !e.name.to_lowercase().contains(&text))
        })
    }

    async fn look_at_the_field(&mut self, shared: &Arc<Mutex<SharedState>>) {
        if let Some((field, _)) = self.field.as_ref().filter(|_| !self.emptied) {
            let client = { shared.lock().await.scene_client.clone() };
            self.emptied = client.read_text(field).await.is_some_and(|text| text.trim().is_empty());
        }
    }
}

/// The Enter whose small signs may end the wait before `next`. A field may be empty at once and the page leave
/// 2 s later: a step that looks for its target would look on the old page.
fn signs_before<E>(next: Option<&Step>, entered: Option<E>) -> Option<E> {
    entered.filter(|_| !next.is_some_and(looks_for_something))
}

/// Decides, look by look, when the screen has reacted and is still again.
struct Watch<'a> {
    before: &'a Scene,
    expect: Expect,
    /// The screen at the last look, once something happened.
    last: Option<u64>,
    /// Only a small sign was seen, so it has to stay still for longer.
    small: bool,
    still: u32,
    calm_by: Duration,
}

impl<'a> Watch<'a> {
    const CALM: Duration = Duration::from_millis(600);
    const GIVE_UP: Duration = Duration::from_secs(6);

    fn new(before: &'a Scene, expect: Expect) -> Self {
        Self { before, expect, last: None, small: false, still: 0, calm_by: Duration::ZERO }
    }

    fn patience(&self) -> Duration {
        Duration::from_millis(match self.expect {
            Expect::Little => 0,
            Expect::Link => 800,
            Expect::Page => 2500,
            Expect::Window => 5000,
        })
    }

    /// Another page, or one on its way.
    fn another_page(&self, now: &Scene) -> bool {
        now.loading
            || now.title != self.before.title
            || now.window_id != self.before.window_id
            // Suggestions below a field come and go by themselves.
            || now.appeared_since(self.before).len() > if self.expect == Expect::Page { 3 } else { 0 }
    }

    /// Whether the wait is over with this look, taken `at` this long after it began.
    fn over(&mut self, at: Duration, now: &Scene, entered: Option<&Entered>) -> bool {
        let another = self.another_page(now);
        let content = now.content();
        let Some(last) = self.last.replace(content) else {
            self.small = !another && entered.is_some_and(|e| e.emptied || e.answered_by(now));
            if !another && !self.small && at < self.patience() {
                self.last = None;
                return false;
            }
            self.calm_by = at + Self::CALM;
            return !self.small && !now.loading && content == self.before.content();
        };
        // Two equal looks in a row, but a page with a clock or a carousel never gets there.
        self.small &= !another;
        self.still = if last == content { self.still + 1 } else { 0 };
        if now.loading {
            self.calm_by = at + Self::CALM;
        }
        let calm = self.still >= if self.small { 2 } else { 1 };
        !now.loading && (calm || at >= self.calm_by) || at >= Self::GIVE_UP
    }
}

/// Waits until the app has reacted and a page that started to load is there. Acting on a page that
/// is on its way out cost a search in real use: the field was "not visible on this window".
async fn settle(shared: &Arc<Mutex<SharedState>>, before: &Scene, expect: Expect, mut entered: Option<&mut Entered>) -> Arc<Scene> {
    let _time = times::part(shared, Part::Settle).await;
    let started = Instant::now();
    let mut watch = Watch::new(before, expect);
    tokio::time::sleep(if entered.is_some() { FIRST_LOOK_AFTER_ENTER } else { FIRST_LOOK }).await;
    loop {
        if let Some(entered) = entered.as_deref_mut() {
            entered.look_at_the_field(shared).await;
        }
        let scene = scene_now(shared).await;
        if watch.over(started.elapsed(), &scene, entered.as_deref()) {
            return scene;
        }
        tokio::time::sleep(LOOK_EVERY).await;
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
    let aim = {
        let _time = times::part(shared, Part::Aim).await;
        aimer.locate(&config, &frame, description).await
    };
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
    let time = times::part(shared, Part::Hands).await;
    let report = as_task(shared, steps_now(shared, raw, reason, space, actor)).await;
    drop(time);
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
    let mut entered: Option<Entered> = None;
    for (i, step) in steps.iter().enumerate() {
        // The user talked: what they say now decides the next step.
        // The first step too: a stop can come while the screen is read.
        if shared.lock().await.halt.load(Ordering::Acquire) != halted_before {
            report.error = Some("stopped before this step: the user took the controls back".into());
            trace::emit("action.halted", json!({ "done": report.done.len(), "left": steps.len() - i }));
            break;
        }
        entered = None;
        match run_step(shared, step, reason.as_deref(), space, actor, &mut last_click, &mut entered).await {
            Ok(line) => report.done.push(line),
            Err(err) => {
                report.error = Some(err);
                break;
            }
        }
        expect = expectation(step, last_click.as_ref());
        // The next target may be on the page that this click opens.
        if changes_page(step) && steps.get(i + 1).is_some_and(looks_for_something) {
            now = settle(shared, &now, expect, signs_before(steps.get(i + 1), entered.as_mut())).await;
        }
    }
    let cache = { shared.lock().await.screen_cache.clone() };
    cache.invalidate().await;

    let after = settle(shared, &now, expect, signs_before(None, entered.as_mut())).await;
    trace::emit("scene.built", scene_event(&after, "after_action"));
    let mut changed = after.change_since(&before);
    if expect == Expect::Page && report.ok() && after.content() == before.content() {
        // The text went somewhere, and nobody saw where: neither sent nor not sent.
        changed = if entered.is_some_and(|e| e.emptied) { TAKEN } else { "NOTHING happened after Enter, so the search or form was probably not sent" }.into();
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

/// Not a proof, so it begins like nothing that counts as one.
const TAKEN: &str = "after Enter the field is empty, and no element shows what became of the text: look at the window before you \
     say that it was sent, and do NOT type it again";

/// Whether a click landed on the address bar of a browser: a field of the window, not of the page.
async fn in_address_bar(shared: &Arc<Mutex<SharedState>>, aimed: &Aimed) -> bool {
    let app = { focused_window(&shared.lock().await.wm_state).map(|w| w.app_id.clone()).unwrap_or_default() };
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
        Step::Type { at, submit, .. } => format!("type submit={submit} {}", name(at).await),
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
    entered: &mut Option<Entered>,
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
                press(shared, &aimed, DiveMouseButton::Left, 1).await?;
                *last_click = Some(aimed);
            }
            let typing = DiveInputOp::TypeText { text: text.clone() };
            let enter = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
            let clicked = last_click.as_ref().and_then(|aimed| aimed.element.clone());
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
                let before = scene_now(shared).await;
                let field = (!element.is_password()).then(|| (element.clone(), text.clone()));
                send(shared, &[enter]).await?;
                *entered = Some(Entered { before, field, emptied: false });
            }
            Ok(typed_line(*submit))
        }
        Step::Keys { keys } => {
            send(shared, &[DiveInputOp::KeyCombo { keys: keys.clone() }]).await?;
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

    /// A page of `names`, each a button.
    fn page(title: &str, names: &[&str]) -> Scene {
        let mut scene = Scene::empty(1, None, "");
        (scene.window_id, scene.title) = ("w".into(), title.into());
        for (i, name) in names.iter().enumerate() {
            scene.elements.push(crate::scene::tests::element(name, 10.0, 30.0 * i as f64, false));
        }
        scene
    }

    /// The first look that ends the wait after Enter, in ms, when the page looks like `at(ms)` and the field is
    /// empty from `emptied` on. The screen is looked at as often as `settle` does it.
    fn waits(before: &Scene, typed: &Scene, emptied: Option<u64>, at: impl Fn(u64) -> Scene) -> u64 {
        waits_for(before, typed, emptied, None, at)
    }

    /// The same, with the step that comes after the Enter.
    fn waits_for(before: &Scene, typed: &Scene, emptied: Option<u64>, next: Option<&Step>, at: impl Fn(u64) -> Scene) -> u64 {
        let field = Element { role: "entry", ..crate::scene::tests::element("Mensagem", 10.0, 400.0, false) };
        let mut entered = Entered { before: Arc::new(typed.clone()), field: Some((field, "Tinta azul".into())), emptied: false };
        let mut watch = Watch::new(before, Expect::Page);
        let mut ms = FIRST_LOOK_AFTER_ENTER.as_millis() as u64;
        loop {
            entered.emptied |= emptied.is_some_and(|from| ms >= from);
            if watch.over(Duration::from_millis(ms), &at(ms), signs_before(next, Some(&entered))) {
                return ms;
            }
            assert!(ms < 10_000, "it never ends");
            ms += LOOK_EVERY.as_millis() as u64;
        }
    }

    #[test]
    fn a_message_that_was_sent_is_not_waited_for() {
        let chat = page("Conversa", &["Enviar", "Anexar"]);
        // the text is on no list: only the field says that it went
        assert!(waits(&chat, &chat, Some(0), |_| chat.clone()) <= 300);
        assert!(waits(&chat, &chat, Some(400), |_| chat.clone()) <= 700, "a slow one is waited for");
        // the field keeps the text, and one thing came up
        let sent = page("Conversa", &["Enviar", "Anexar", "Apagar mensagem"]);
        assert!(waits(&chat, &chat, None, |_| sent.clone()) <= 300);
    }

    #[test]
    fn a_slow_search_is_waited_for() {
        let shop = page("Loja", &["Entrar", "Carrinho"]);
        // while it was typed, suggestions came up; Enter closes them, and the shop answers 1.5 s later
        let mut typed = page("Loja", &["Entrar", "Carrinho", "tinta azul fosca", "Limpar histórico"]);
        typed.elements[2].role = "item";
        let results = page("tinta azul - Loja", &["Entrar", "Carrinho", "Adicionar", "Filtrar"]);
        let slow = |ms: u64| if ms < 1500 { shop.clone() } else { results.clone() };
        assert!((1500..2500).contains(&waits(&shop, &typed, None, slow)));
        // suggestions that arrive after Enter are no answer either
        let late = |ms: u64| if ms < 200 { shop.clone() } else if ms < 1500 { typed_only(&typed) } else { results.clone() };
        assert!((1500..2500).contains(&waits(&shop, &shop, None, late)));
        // nor does a page on its way out count, however still it is
        let mut loading = shop.clone();
        loading.loading = true;
        let loads = |ms: u64| if ms < 200 { shop.clone() } else if ms < 1800 { loading.clone() } else { results.clone() };
        assert!(waits(&shop, &typed, Some(0), loads) >= 1800);
    }

    #[test]
    fn a_step_that_looks_for_its_target_waits_for_the_page_that_leaves_late() {
        // F89, enter-late-2s-empties: the field is empty at once, and the page leaves 2 s later
        let shop = page("Loja", &["Entrar"]);
        let results = page("tinta azul - Loja", &["Entrar", "Primeiro resultado"]);
        let late = |ms: u64| if ms < 2000 { shop.clone() } else { results.clone() };
        let step = |raw: Value| parse_step(&raw).unwrap();
        let click = step(json!({ "type": "click", "target": "Primeiro resultado" }));
        assert!(waits_for(&shop, &shop, Some(0), Some(&click), late) >= 2000);
        let key = step(json!({ "type": "key", "key": "Tab" }));
        assert!(waits_for(&shop, &shop, Some(0), Some(&key), late) <= 300, "a key looks for nothing");
        assert!(waits(&shop, &shop, Some(0), late) <= 300, "with nothing after it there is nothing to miss");
    }

    /// The page with its suggestions and without the button that came with them.
    fn typed_only(typed: &Scene) -> Scene {
        let mut scene = typed.clone();
        scene.elements.truncate(3);
        scene
    }

    #[test]
    fn an_enter_that_did_nothing_uses_up_the_wait() {
        let shop = page("Loja", &["Entrar", "Carrinho"]);
        let typed = page("Loja", &["Entrar", "Carrinho", "Limpar"]);
        assert!(waits(&shop, &shop, None, |_| shop.clone()) >= 2500);
        assert!(waits(&shop, &typed, None, |_| typed.clone()) >= 2500, "what the typing brought up is no answer");
    }

    #[test]
    fn a_page_that_never_stands_still_is_left_at_last() {
        let chat = page("Conversa", &["Enviar"]);
        let clock = |ms: u64| page("Conversa", &["Enviar", if ms / 90 % 2 == 0 { "12:01" } else { "12:02" }]);
        assert!(waits(&chat, &chat, Some(0), clock) <= 900);
    }

    #[test]
    fn a_text_nobody_saw_arrive_is_neither_sent_nor_not_sent() {
        for proof in ["another window is active now", "the page changed", "appeared: ", "went away: ", "NOTHING happened"] {
            assert!(!TAKEN.starts_with(proof));
        }
        assert!(TAKEN.contains("do NOT type it again"));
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
