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
use lume_wm::{DiveInputOp, DiveMode, DiveMouseButton, DiveReason, WmState, WmWindow};
use lume_dive_core::config::DiveConfig;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use unicode_segmentation::UnicodeSegmentation;

use crate::brake::{Action, Brake, Escaped, MENU_GONE_WITHIN, Touch, held_by_a_menu, menu_owner};
use crate::capture::{CapturedFrame, Sight, picture_of_now};
use crate::daemon::{GO_FIRST, known_front, CHECK_BEFORE_ENTER, DIVE_OFF, NO_FRONT, STOPPED, FRONT_CHANGED, LOOK_AGAIN, NotSent, PICTURE_OLD, Pinned, REPEATED, REPEATED_LATER, asks_for_a_deed, RESIZED, SharedState, Went, as_task, dispatch, remap_point, refresh_windows, task_gen};
use crate::glide::{self, Pace, Reach};
use crate::proof::{self, Fate};
use crate::look::MARK_BASE;
use crate::router::normalize_pt;
use crate::scene::{About, Element, Rect, Scene, SceneClient, Words, WordsShown, scene_event};
use crate::times::{self, Part};
use crate::titles::same_title;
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
/// Looks in a row that have to find a field empty after its Enter.
const EMPTY_LOOKS: u32 = 3;
/// Failures in a row after which the assistant must stop and tell the user.
const MAX_FAILURES: usize = 3;
/// The same for a window that has another size each time: as often as the quick way looks at the screen.
const MAX_RESIZES: usize = 5;

/// The last batch that was turned down.
#[derive(Debug, Clone, Copy)]
struct Down {
    /// When it ended.
    at: Instant,
    /// How often the model had looked by then.
    looks: u64,
    /// How long the model took for its answers since the last one that counted.
    thought: Duration,
    #[cfg(test)]
    thinks: Option<Duration>,
}

/// What was already done for the current request. A model that sees no visible change tends to
/// repeat the same click forever (traced live: 8 identical clicks), which could submit a form
/// eight times, so repetition is stopped here and not only asked for in the prompt.
#[derive(Debug, Default)]
pub struct TurnGuard {
    actor: Actor,
    batches: usize,
    failures: usize,
    /// Batches in a row of which nothing went out for what the user has open: a menu, another window in front, or an
    /// Escape that found no way. That is no mistake of the model, so it is not in `failures`.
    turned_down: usize,
    last_down: Option<Down>,
    /// It was a menu.
    by_menu: bool,
    /// The same for a window that has another size each time.
    resized: usize,
    /// Clicks and scrolls with something else under the pointer, since a click last showed on the screen: neither
    /// a look nor another step that works gives more of them.
    pub(crate) missed: usize,
    last: Option<LastBatch>,
    /// The one Escape that goes out after the last try, so that no menu stays open.
    escape: Escape,
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Escape {
    #[default]
    Left,
    Going,
    Gone,
}

#[derive(Debug)]
struct LastBatch {
    /// The steps by what they mean: element ids change with every scene.
    intent: Vec<String>,
    /// Signature of the screen it left behind.
    screen: u64,
    /// All of it was clicks on what only opens, and it went on to another page of the same window.
    moved_on: bool,
    error: Option<String>,
}

/// A name as the tree or a model gives it, without what it is.
fn bare(name: &str) -> String {
    let name = normalize_pt(name);
    ["botao ", "link ", "o botao ", "o link "].iter().find_map(|what| name.strip_prefix(what)).map_or(name.clone(), String::from)
}

/// What a button is, as far as the tree tells: whether it may be pressed again for the same request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presses {
    /// It looks, goes on, opens or closes. On another page of the same window it is another button.
    Opens,
    /// It keeps what was edited, puts something away, or is a link of whatever name: again only when something was
    /// pressed on another page meanwhile. A title that changed may be its own doing.
    Leaves,
    /// It adds one more of a thing: once for each thing, whatever the title says.
    Adds,
    /// It may send, buy or erase, or nobody knows: once for each request.
    Once,
}

impl Presses {
    pub(crate) fn of(role: &str, name: &str) -> Self {
        const OPENS: &[&str] = &[
            "proximo", "proxima", "proxima pagina", "proxima etapa", "proximo passo", "avancar", "seguinte", "anterior", "pagina anterior", "voltar", "buscar", "pesquisar", "procurar", "menu", "inicio",
            "ver", "ver mais", "ver menos", "ver tudo", "mostrar mais", "mostrar menos", "carregar mais", "detalhes", "ver detalhes", "mais detalhes", "leia mais", "ler mais", "abrir", "fechar", "editar", "pular",
            "expandir", "recolher", "next", "next page", "next step", "previous", "previous page", "back", "search", "home", "view", "show more", "show less", "see more", "load more", "details", "view details",
            "read more", "open", "close", "edit", "skip", "expand", "collapse",
        ];
        /// Before one of these it is done, and not looked at: "Fazer pedido".
        const DOES: &[&str] = &["fazer", "faca", "realizar", "efetuar", "criar", "novo", "nova", "refazer", "repetir", "place", "make", "new"];
        const LEAVES: &[&str] = &["salvar", "salvar alteracoes", "save", "save changes", "arquivar", "archive"];
        /// How these begin: the name of the thing may follow.
        const ADDS: &[&str] = &["adicionar ", "add ", "colocar no ", "colocar na ", "por no ", "por na "];
        /// Links whose name says too little, or that change something without a word of it.
        const UNSURE: &[&str] = &["ok", "okay", "sim", "yes", "continuar", "continue", "prosseguir", "proceed", "aplicar", "apply", "curtir", "like", "seguir", "follow"];
        /// In the name of a link these are what it leads to.
        const THINGS: &[&str] = &["pedido", "pedidos", "agenda", "assinatura", "pagamento", "pagamentos", "transferencia", "payment", "order"];
        let name = bare(name);
        let does_something = || {
            let things = !neg(109) && name.split(' ').any(|word| DOES.contains(&word)) && asks_for_a_deed(&name);
            things || asks_for_a_deed(&name.split(' ').filter(|word| !THINGS.contains(word)).collect::<Vec<_>>().join(" "))
        };
        let is = |names: &[&str]| names.contains(&name.as_str());
        if is(OPENS) || role == "menu" {
            Self::Opens
        } else if is(LEAVES) {
            Self::Leaves
        } else if ADDS.iter().any(|begins| format!("{name} ").starts_with(begins)) {
            // "Adicionar e pagar".
            const MONEY: &[&str] = &["saldo", "credito", "creditos", "funds", "credit", "credits"];
            if !neg(111) && asks_for_a_deed(&name) || !neg(136) && name.split(' ').any(|word| MONEY.contains(&word)) { Self::Once } else { Self::Adds }
        } else if role == "link" && !name.is_empty() && !is(UNSURE) && !does_something() {
            Self::Leaves
        } else {
            Self::Once
        }
    }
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

    #[cfg(test)]
    pub(crate) fn fails(&mut self) {
        self.record(LastBatch { intent: Vec::new(), screen: 0, moved_on: false, error: Some("failed".into()) });
    }

    /// What comes next is of the same answer of the model, or of a later one: no test goes by how fast it runs.
    #[cfg(test)]
    pub(crate) fn at_once_again(&mut self) {
        self.thinks_for(Duration::ZERO);
    }

    /// How long the model takes for what comes next, whatever the clock says.
    #[cfg(test)]
    fn thinks_for(&mut self, thinks: Duration) {
        if let Some(last) = &mut self.last_down {
            last.thinks = Some(thinks);
        }
    }

    #[cfg(test)]
    pub(crate) fn a_while_later(&mut self) {
        self.thinks_for(Duration::from_secs(5));
    }

    /// Refuses the batch when it would repeat the previous one on an unchanged screen.
    #[cfg(test)]
    fn admit(&mut self, intent: &[String], screen: u64) -> Result<(), String> {
        self.admit_with(intent, screen, false)
    }

    /// `closes_menu`: it is an Escape alone, and a menu is open.
    fn admit_with(&mut self, intent: &[String], screen: u64, closes_menu: bool) -> Result<(), String> {
        let most = if self.actor == Actor::Agent { MAX_AGENT_BATCHES } else { MAX_BATCHES_PER_TURN };
        if self.batches >= most {
            return Err(format!(
                "stopped: {most} action batches for one request. Tell the user where it got stuck"
            ));
        }
        // A model that changes the target a little each time never repeats itself exactly (traced
        // live: 11 failed clicks in 18 s, each announced out loud).
        let over = self.failures >= MAX_FAILURES || self.missed >= MAX_FAILURES;
        if closes_menu && self.escape == Escape::Left && (over || self.turned_down >= MAX_FAILURES) {
            self.escape = Escape::Going;
            self.batches += 1;
            return Ok(());
        }
        if self.turned_down >= MAX_FAILURES || self.resized >= MAX_RESIZES {
            return Err(format!(
                "stopped: the windows changed {} times in a row before anything could be done, or a menu was open. \
                 Do not act again; tell the user in one sentence what did not work",
                self.turned_down.max(self.resized)
            ));
        }
        if over {
            if self.missed >= MAX_FAILURES {
                return Err(format!(
                    "stopped: {MAX_FAILURES} times in this request something else was under the pointer. \
                     Do not act again; tell the user in one sentence what did not work"
                ));
            }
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
            // The screen it left behind is another page, whose "Next" was not pressed yet.
            && !(last.moved_on && !neg(93))
        {
            // Telling a failure apart matters: "already done" made the assistant announce a
            // search that never happened.
            return Err(match last.error.as_deref() {
                Some(error) if !neg(110) && error.starts_with(GONE) => format!("already done: {error}"),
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

    /// Nothing of a batch went out for what the user has open. Several calls in one answer of the model are one try, for
    /// it knows no more at the last than at the first: the next counts after a look (`looks`) or a while. `menu`: that
    /// was in the way.
    ///
    /// `asked`: when it came in. What the Dive itself takes for a batch, on a busy machine, is no thinking of the model,
    /// and what the model takes adds up: many quick answers are not one.
    fn turn_down(&mut self, looks: u64, menu: bool, asked: Instant) {
        /// So long takes no model from one answer to the next.
        const AGAIN: Duration = Duration::from_secs(1);
        let since = |last: Down| {
            let thinks = asked.saturating_duration_since(last.at);
            #[cfg(test)]
            let thinks = last.thinks.unwrap_or(thinks);
            last.thought + thinks
        };
        let thought = self.last_down.filter(|last| last.looks == looks).map(since).filter(|thought| *thought < AGAIN);
        self.turned_down += usize::from(thought.is_none());
        self.last_down = Some(Down {
            at: Instant::now(),
            looks,
            thought: thought.unwrap_or_default(),
            #[cfg(test)]
            thinks: None,
        });
        self.by_menu = menu;
        self.kept_back();
    }

    #[cfg(test)]
    pub(crate) fn was_not_turned_down(&self) -> bool {
        self.turned_down == 0
    }

    fn stopped_by_a_menu(&self) -> bool {
        self.by_menu && self.turned_down >= MAX_FAILURES
    }

    fn menu_is_gone(&mut self) {
        if self.by_menu {
            self.way_is_free();
        }
    }

    /// The last Escape did not go out, and may try again: as often as anything else.
    fn kept_back(&mut self) {
        if self.escape == Escape::Going {
            self.escape = if self.turned_down < MAX_FAILURES && self.resized < MAX_RESIZES { Escape::Left } else { Escape::Gone };
        }
    }

    /// Something went out, or what was in the way is gone.
    pub(crate) fn way_is_free(&mut self) {
        (self.turned_down, self.last_down, self.by_menu, self.resized) = (0, None, false, 0);
    }

    fn record(&mut self, batch: LastBatch) {
        if self.escape == Escape::Going {
            // It gives no more tries.
            self.escape = Escape::Gone;
            return;
        }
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
    pub(crate) fn is_empty(&self) -> bool {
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
            // Typed, a tab is a key: it leaves the field, and the rest goes into whatever comes next.
            let text = raw["text"].as_str().unwrap_or_default().replace('\t', " ");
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
    /// The window the point is on.
    window: Pinned,
    /// The one in front, for a point on another: a menu of it may be over that one.
    menu_of: Option<Pinned>,
    /// A menu was open as the picture was taken, so the point may be in it.
    in_menu: bool,
}

impl Aimed {
    /// Where the point comes from: the window it is on was told by this picture.
    fn by_picture(mut self, sight: &Arc<Sight>) -> Self {
        for window in std::iter::once(&mut self.window).chain(&mut self.menu_of) {
            window.seen = Some(Arc::clone(sight));
        }
        self
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub error: Option<String>,
    /// One line per executed step, in the words the model should use to report back.
    pub done: Vec<String>,
    /// What became of each step that was tried, in order. Empty when the batch was turned down whole.
    pub fates: Vec<Fate>,
    /// What was seen of each of them, for whoever writes them down.
    pub saw: Vec<Saw>,
    /// What is different on screen after the batch.
    pub changed: Option<String>,
    pub scene: Option<Arc<Scene>>,
    /// A click in a menu, and nothing on the screen that says it was chosen.
    pub(crate) unseen: bool,
    /// A click went to an open menu.
    pub(crate) in_menu: bool,
}

/// What a step was aimed at and how far it got.
#[derive(Debug, Clone, Default)]
pub struct Saw {
    pub aim: Option<Aim>,
    /// The field was read and holds the text.
    pub read: bool,
    /// The click that gives the keyboard went out, on something that is no known text field. When the
    /// step failed, its fate is of the rest.
    pub clicked: bool,
    /// The whole text went out, and only its Enter is missing.
    pub typed: bool,
    /// The pointer was the last thing to move, and nothing came up for it.
    pub idle: bool,
    /// The app says what has the keyboard, and that takes no text: a button, a link, a tab. Saying nothing
    /// is another thing, as a page that draws itself does.
    pub nowhere: bool,
    /// The page that a text was typed in, and the field: its name, and which one of that name.
    pub typed_on: Option<About>,
    pub typed_in: Option<(String, Option<(usize, usize)>)>,
}

/// The spot a step ended up at, and what is there.
#[derive(Debug, Clone, Default)]
pub struct Aim {
    pub point: (f64, f64),
    pub role: &'static str,
    pub name: String,
    pub area: Option<Rect>,
    /// The window it is in, and its title then.
    pub window: String,
    pub page: String,
    /// What is known there when the step named only a place: role, name and area.
    pub under: Option<(&'static str, String, Rect)>,
    /// It was in an open menu, by what the step calls it: what the tree has there is behind the menu.
    pub menu: Option<String>,
    /// By the right button, which only brings a menu up.
    pub right: bool,
    /// Nobody knows what that window shows.
    pub blank: bool,
    /// What is there takes a text.
    pub editable: bool,
    /// What there was to press and to fill in there. Empty where nobody knows.
    pub parts: Vec<String>,
    /// What the page is about, and which one it is of how many of the same name. Read only for what [`Presses::Adds`].
    pub about: Option<About>,
    pub among: Option<(usize, usize)>,
}

impl Aim {
    /// What the tree has there.
    pub(crate) fn known(&self) -> Option<(&'static str, &str, Rect)> {
        let element = self.area.map(|area| (self.role, self.name.as_str(), area));
        element.or(self.under.as_ref().map(|(role, name, area)| (*role, name.as_str(), *area)))
    }

    pub(crate) fn presses(&self) -> Presses {
        self.known().map_or(Presses::Once, |(role, name, _)| Presses::of(role, name))
    }
}

/// What one step of a batch leaves for the next, and for the report.
#[derive(Default)]
struct Hand {
    last_click: Option<Aimed>,
    saw: Saw,
    /// `SharedState::sent` before what is still missing of this step.
    sent: u64,
    /// The last text of the batch may not be whole: see [`enter_may_follow`].
    unsure_text: bool,
    /// Where the step before left the keyboard: the next one is for that window, unless it says where.
    kept: Option<Kept>,
    /// What came right before is a text, without its Enter.
    typed: bool,
    /// The windows that were there before the last click or key, and their processes.
    known: Vec<(String, u32)>,
    /// This step ended with an Enter whose field says what became of the text.
    entered: Option<Entered>,
    /// A window that a step of this batch opened, and the one it came from: closed, it leaves the keyboard there.
    opened: Option<(String, String)>,
    /// A menu is open over the window in front.
    in_front_of_menu: bool,
    /// An Enter goes after the text of this step, with it or as the next one.
    enters: bool,
    /// The last text was added to a draft that nobody asked to send.
    draft: bool,
}

#[derive(Debug)]
struct Kept {
    window: Pinned,
    /// It was a click, a shortcut or an Enter: a new window of the same program may be of it, for the step right after.
    opens: bool,
    /// It was a click, on this element if one is known.
    click: Option<Option<Element>>,
    /// It was a shortcut that opens a window as a rule, which may take until then to come.
    comes_by: Option<Instant>,
}

impl Kept {
    fn at(window: &Pinned, opens: bool) -> Self {
        Self { window: Pinned::anywhere(&window.id), opens, click: None, comes_by: None }
    }
}

/// Sends the Enter of a text when it may go, and keeps for a later one whether it may.
async fn enter_after(shared: &Arc<Mutex<SharedState>>, hand: &mut Hand, typed: Typed, enter: Option<DiveInputOp>, window: &Pinned) -> Result<(), String> {
    // What was in doubt before it may still be there, and would go along: seen to be there is not seen to be alone.
    let doubted = hand.unsure_text || shared.lock().await.holds_enter();
    let may = enter_may_follow(typed, BLIND_ENTER) && (typed.alone || !doubted);
    trace::emit("enter.judged", json!({ "read": typed.read, "no_tree": typed.no_tree, "letters": typed.letters, "may": may, "asked": enter.is_some() }));
    hand.unsure_text = !may;
    shared.lock().await.text_is_unsure(!may);
    match enter {
        Some(_) if !may => Err(CHECK_BEFORE_ENTER.into()),
        Some(enter) => {
            // A window that came up while the text was typed is not of this Enter.
            fresh_wm(shared).await;
            hand.known = windows_now(shared).await;
            try_send(shared, &[enter], window).await.map_err(|err| match err.why.as_str() {
                FRONT_CHANGED => left_written(err.why),
                _ => enter_failed(&err),
            })
        }
        None => {
            hand.typed = true;
            Ok(())
        }
    }
}

impl Hand {
    /// The step that comes after `before` goes to `window`.
    fn came_to(&mut self, before: Option<&Kept>, window: &str) {
        if let Some(from) = before.map(|kept| &kept.window.id).filter(|from| *from != window) {
            self.opened = Some((window.into(), from.clone()));
        }
    }

    fn aims(&mut self, at: &Target, right: bool, aimed: &Aimed, wm: &WmState, scene: Option<&Scene>) {
        // No window has the keyboard for other reasons too, and lume-comp knows of the menus of GTK and Qt.
        let open = !neg(128) && aimed.in_menu && (neg(135) || wm.popup_window != Some(None) || scene.is_some_and(Scene::menu_open));
        let menu = open.then(|| at.text.clone().unwrap_or_default());
        let element = aimed.element.as_ref().filter(|_| menu.is_none());
        let scene = scene.filter(|scene| scene.window_id == aimed.window.id);
        // Something as large as a page says nothing of what was pressed in it.
        let small = |e: &&Element| e.rect.w * e.rect.h < 60_000.0;
        let under = scene.filter(|_| element.is_none() && menu.is_none()).and_then(|scene| scene.elements_at(aimed.point.0, aimed.point.1).into_iter().find(small));
        self.saw.aim = Some(Aim {
            point: aimed.point,
            role: element.map_or("", |e| e.role),
            name: element.map(|e| e.name.clone()).unwrap_or_default(),
            area: element.map(|e| e.rect),
            window: aimed.window.id.clone(),
            page: wm.windows.iter().find(|w| w.id == aimed.window.id).map(|w| w.title.clone()).unwrap_or_default(),
            under: under.map(|e| (e.role, e.name.clone(), e.rect)),
            blank: element.is_none() && menu.is_none() && scene.is_none_or(|scene| scene.elements.is_empty()),
            editable: element.or(under).is_some_and(Element::is_editable),
            parts: scene.map(Scene::parts).unwrap_or_default(),
            about: None,
            among: None,
            menu,
            right,
        });
    }
}

impl Report {
    /// Nothing was done, because the windows are not the ones the model saw, or it has to go to one first. What waits for a look at a menu is a
    /// try like any other: its click went out, and a menu that never shows that it closed would be clicked for ever.
    pub(crate) fn held_back(&self) -> bool {
        self.done.is_empty() && self.error.as_deref().is_some_and(|err| [FRONT_CHANGED, GO_FIRST, LOOK_AGAIN, PICTURE_OLD, RESIZED].contains(&err))
    }

    /// Its first step was turned down for what was under the pointer, and lume-comp said that nothing of that step went
    /// out. Only then is the same one again no second click.
    pub(crate) fn missed_whole(&self) -> bool {
        self.error.as_deref() == Some(POINTER_ELSEWHERE) && self.fates == [Fate::Nothing]
    }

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
    refresh_windows(shared).await;
    shared.lock().await.wm_state.clone()
}

/// Whoever reads a menu of another app closes it in a moment, and the request need not end for that. The first time the
/// model hears of it at once and looks; when it comes back and that menu is still there, it waits, once for each menu.
/// Not for a click on the window of that menu: that one may be for the menu itself.
async fn wait_for_the_user(shared: &Arc<Mutex<SharedState>>, step: &Step, space: Option<&str>, epoch: u64) {
    const READS_WITHIN: Duration = if cfg!(test) { Duration::from_millis(600) } else { Duration::from_secs(4) };
    {
        let st = shared.lock().await;
        if st.menu_met.is_none() || window_of_point(&st, step, space) == st.menu_met {
            return;
        }
    }
    let by = Instant::now() + READS_WITHIN;
    while shared.lock().await.waits_for_a_menu(Instant::now() >= by) && !is_over(shared, epoch).await {
        tokio::time::sleep(Duration::from_millis(40)).await;
        refresh_windows(shared).await;
    }
}

/// The window under the point of `step`, as in the last picture.
fn window_of_point(st: &SharedState, step: &Step, space: Option<&str>) -> Option<String> {
    let (Step::Click { at, .. } | Step::Hover { at } | Step::Scroll { at, .. } | Step::Type { at, .. }) = step else { return None };
    let (mut x, mut y) = at.point?;
    if let Some(capture) = &st.last_capture {
        remap_point(capture, space, &mut x, &mut y);
    }
    Pinned::for_ops(&st.wm_state, &st.config, &[DiveInputOp::PointerMoveAbs { x, y }]).ok().map(|on| on.id)
}

/// The same, once the menu that the last Escape was for is gone. It has as long as before a click.
async fn wm_after_escape(shared: &Arc<Mutex<SharedState>>) -> WmState {
    let by = Instant::now() + MENU_GONE_WITHIN;
    loop {
        let wm = fresh_wm(shared).await;
        if focused_window(&wm).is_some() || shared.lock().await.escaped != Escaped::Just || Instant::now() >= by {
            return wm;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Rebuilds the scene of the focused window and traces it.
pub async fn refresh_scene(shared: &Arc<Mutex<SharedState>>, trigger: &str) -> Arc<Scene> {
    let wm = fresh_wm(shared).await;
    let scene = read_scene(shared, &wm).await;
    trace::emit("scene.built", scene_event(&scene, trigger));
    scene
}

async fn read_scene(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Arc<Scene> {
    let scene = scene_of(shared, wm).await;
    crate::a11y::came_too_early(shared, wm, &scene).await;
    scene
}

async fn scene_of(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Arc<Scene> {
    #[cfg(test)]
    if let Some(screen) = tests::screen() {
        return screen;
    }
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
    let (comp, arrivals) = {
        let st = shared.lock().await;
        (st.comp.clone(), st.arrivals.clone())
    };
    let capture = picture_of_now(&comp, &arrivals, &wm, &config, Some(&win.id), Some(AIM_CAPTURE_DIM));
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
    // What is found in it gets clicked on later.
    if frame.sight.is_none() {
        return Err("no picture: the windows were moving".into());
    }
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
    /// What pointing at something may bring up.
    Tip,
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
pub async fn after_opening(shared: &Arc<Mutex<SharedState>>, before: &Arc<Scene>) -> String {
    let after = settle(shared, before, Expect::Window, Awaits::Nothing).await;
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

/// An Enter that ended a text, which its field held whole right before.
thread_local! { pub(crate) static NEG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
pub(crate) fn neg(n: u32) -> bool { NEG.get() == n }
pub(crate) struct Entered {
    field: Element,
    text: String,
    window: String,
    title: String,
    /// `SharedState::sent` with this Enter as the last thing that went out.
    sent: u64,
    /// The texts and notices from before the Enter. `None` when the app does not tell.
    words: Option<WordsShown>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Given {
    /// Nothing to go by: the screen decides as for any other Enter.
    No,
    /// The field gave the text away, and nothing came up that may be a refusal.
    Sent,
    /// It did, and something came up that has to be read.
    Told,
}


/// Whether the page gives proof now that it did not take a text that was seen to go. The question is the other way
/// round here: in doubt the answer stands, for much comes up in a conversation meanwhile. Nothing of another window
/// is read.
pub(crate) async fn was_taken_back(shared: &Arc<Mutex<SharedState>>, given: &GivenAway) -> bool {
    let wm = fresh_wm(shared).await;
    let (entered, before) = (&given.entered, &given.before);
    let there = |id: &str, title: &str| id == entered.window && same_title(title, &entered.title, false);
    if !focused_window(&wm).is_some_and(|w| there(&w.id, &w.title)) {
        // It went on to something else, and what is there now says nothing of this.
        return false;
    }
    let now = read_scene(shared, &wm).await;
    if !there(&now.window_id, &now.title) {
        return false;
    }
    let client = { shared.lock().await.scene_client.clone() };
    let same = now.elements.iter().any(|e| e.obj == entered.field.obj && e.is_editable() && !e.is_password());
    let back = same && client.read_text(&entered.field).await.is_some_and(|shown| is_alone(&shown, &entered.text));
    let new = match &entered.words {
        Some(words) => client.words_since(&now, words).await.unwrap_or_default(),
        None => Vec::new(),
    };
    let offers = now.appeared_since(before).iter().any(|e| e.obj != entered.field.obj && offers_to_send_again(&e.name, &entered.text));
    let proven = back || offers || now.asks_to_sign_in() && !before.asks_to_sign_in() || new.iter().any(|words| tells_it_was_not_sent(words, &entered.text));
    // Another batch may have done it.
    proven && shared.lock().await.sent() == entered.sent
}

/// An Enter whose text was seen to go, and the screen before it.
pub(crate) struct GivenAway {
    entered: Entered,
    before: Arc<Scene>,
}

impl Entered {
    /// Whether the same field, in the same window and page, is there and empty, with nothing sent since.
    async fn is_empty(&self, shared: &Arc<Mutex<SharedState>>, now: &Scene) -> bool {
        let same = now.window_id == self.window
            && now.title == self.title
            && !now.loading
            && now.elements.iter().any(|e| e.obj == self.field.obj && e.is_editable() && !e.is_password());
        if !same {
            return false;
        }
        let client = { shared.lock().await.scene_client.clone() };
        client.read_text(&self.field).await.is_some_and(|text| text.trim().is_empty())
            // Another batch may have emptied it.
            && shared.lock().await.sent() == self.sent
    }

    async fn given(&self, shared: &Arc<Mutex<SharedState>>, before: &Scene, now: &Scene) -> Given {
        if !self.is_empty(shared, now).await {
            return Given::No;
        }
        let client = { shared.lock().await.scene_client.clone() };
        let new = match &self.words {
            Some(words) => client.words_since(now, words).await,
            None => None,
        };
        let given = match new {
            _ if now.asks_to_sign_in() && !before.asks_to_sign_in() => Given::Told,
            _ if now.appeared_since(before).iter().any(|e| e.obj != self.field.obj && may_refuse(&e.name, &self.text)) => Given::Told,
            Some(new) if new.iter().any(|words| stands_in_the_way(words, &self.text)) => Given::Told,
            Some(_) => Given::Sent,
            None => Given::No,
        };
        trace::emit("enter.given", json!({ "given": format!("{given:?}"), "words": self.words.is_some() }));
        given
    }
}

/// What an app says of a text that it does not take, in whole words without accents. With `*` it is only the beginning
/// of a word. One that is common in a conversation stands with the words around it.
const REFUSALS: &[&str] = &[
    "erro", "erros", "errad*", "falh*", "problema*", "invalid*", "recus*", "rejeit*", "negad*", "bloquead*", "expirou", "expirad*", "excedeu", "excedid*",
    "obrigatori*", "preencha", "indisponivel", "desconectad*", "offline", "captcha", "robo", "reenviar", "reenvie", "aguarde", "espere", "permissao", "autorizad*",
    "administrador*", "nao envi*", "nao foi envi*", "nao foi entreg*", "nao entreg*", "nao foi possivel", "nao e possivel", "nao pode ser", "nao pode envi*",
    "nao conseguimos", "nao encontrad*", "muito long*", "muito grande", "rapido demais", "muitas mensagens", "limite de", "atingiu o limite", "sem internet",
    "sem conexao", "sem sinal", "tente novamente", "tente de novo", "tentar novamente", "tentar de novo", "tente mais tarde", "faca login", "fazer login",
    "entre na sua conta", "entrar na conta", "entrar com", "iniciar sessao", "sessao terminou",
    "error", "errors", "fail*", "invalid", "wrong", "problem", "unable", "couldn t", "could not", "can t", "cannot", "not sent", "not deliver*", "not allowed",
    "not found", "not authorized", "no permission", "too many", "too long", "too fast", "slow down", "try again", "try later", "retry", "resend", "required",
    "denied", "rejected", "blocked", "expired", "exceeded", "unavailable", "disconnected", "no connection", "no internet", "please wait", "sign in", "log in", "robot",
    "sera enviad*", "na fila", "aguardando envio", "will be sent", "queued",
];

/// What a notice that was there all along may still say of a text: the others are about something else.
const NO_WAY_OUT: &[&str] = &[
    "sem internet", "sem conexao", "sem sinal", "desconectad*", "voce esta offline", "nao pode envi*", "no internet", "no connection", "disconnected",
    "you are offline", "you re offline", "can t send", "cannot send",
];

/// What only a text that did not go is told of.
const NOT_SENT: &[&str] = &[
    "nao enviad*", "nao foi envi*", "nao foi entreg*", "nao entreg*", "nao foi possivel envi*", "nao pode ser envi*", "nao pode envi*", "falha ao envi*", "falha no envio", "erro ao envi*",
    "erro no envio", "envio falhou", "not sent", "not deliver*", "was not sent", "was not deliver*", "wasn t sent", "failed to send", "failed to deliver", "could not send", "couldn t send",
    "could not be sent", "couldn t be sent", "can t send", "cannot send", "sending failed", "send failed",
];

/// The names of what sends a text that did not go again.
const SENDS_AGAIN: &[&str] = &["reenviar", "enviar novamente", "enviar de novo", "tentar novamente", "tentar de novo", "tente novamente", "tente de novo", "retry", "resend", "send again", "try again"];

/// What a notice of an incoming message begins with. The words of somebody else follow.
const FROM_OTHERS: &[&str] = &["nova mensagem", "novas mensagens", "nova notificacao", "new message", "new messages", "digitando", "typing"];

/// Whether `said` tells of `text` that it did not go, and not somebody who talks about such a thing: it says little
/// more than that.
fn says_not_sent(said: &str, text: &str) -> bool {
    const MOST: usize = 10;
    const NAMES: &[&str] = &["a", "o", "sua", "seu", "esta", "essa", "mensagem", "texto", "comentario", "your", "the", "this", "message", "text", "comment"];
    let (said, text) = (format!(" {} ", normalize_pt(said)), format!(" {} ", normalize_pt(text)));
    let rest = said.replace(&text, " ");
    // the hour of the message, and what it is called
    let words: Vec<&str> = rest.split_whitespace().skip_while(|word| word.bytes().all(|b| b.is_ascii_digit()) || NAMES.contains(word)).collect();
    words.len() <= MOST && begins_with(&words.join(" "), NOT_SENT)
}

fn begins_with(said: &str, signs: &[&str]) -> bool {
    signs.iter().any(|sign| match sign.strip_suffix('*') {
        Some(begins) => said.starts_with(begins),
        None => said.strip_prefix(sign).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')),
    })
}

/// A control that came up, by its name: an item of a conversation may be one too, and says much more.
fn offers_to_send_again(name: &str, text: &str) -> bool {
    begins_with(&normalize_pt(name), SENDS_AGAIN) && name.split_whitespace().count() <= 4 && normalize_pt(name) != normalize_pt(text) || says_not_sent(name, text)
}

/// Whether what came up some time after the Enter proves that the text did not go.
fn tells_it_was_not_sent(words: &Words, text: &str) -> bool {
    let from_others = has_sign(&normalize_pt(&words.said), FROM_OTHERS);
    let refuses = words.notice && !words.is_old() && !words.only_counts() && !from_others && may_refuse(&words.said, text);
    refuses || !words.is_old() && !from_others && says_not_sent(&words.said, text)
}

/// What a notice says when all went well.
const TAKEN: &[&str] = &["enviad*", "entregue", "recebid*", "recebemos", "sent", "delivered", "received"];

/// Whether `said` has one of `signs`. Both are normalized, and what counts is a whole word, or its beginning.
fn has_sign(said: &str, signs: &[&str]) -> bool {
    let said = format!(" {said} ");
    signs.iter().any(|sign| match sign.strip_suffix('*') {
        Some(begins) => said.contains(&format!(" {begins}")),
        None => said.contains(&format!(" {sign} ")),
    })
}

/// Whether a page that says this after an Enter may be refusing the text. In doubt it does: that costs a look,
/// and the other mistake is telling the user that something went out. The text itself, now in the
/// conversation, says nothing, and neither does a piece of it.
fn may_refuse(said: &str, text: &str) -> bool {
    let (said, text) = (normalize_pt(said), normalize_pt(text));
    let refuses = |said: &str| has_sign(said, REFUSALS);
    if !refuses(&said) {
        return false;
    }
    let (padded, whole) = (format!(" {said} "), format!(" {text} "));
    let piece = said == text || said.contains(' ') && whole.contains(&padded);
    !piece && !(refuses(&text) && !refuses(&padded.replace(&whole, " ")))
}

/// Whether something that is there after the Enter has to be read before anybody says that the text was sent.
fn stands_in_the_way(words: &Words, text: &str) -> bool {
    let told = normalize_pt(&words.said);
    if words.is_old() {
        // It may still say why.
        return has_sign(&told, NO_WAY_OUT);
    }
    // One that went blank is what a form does with an error once all is well.
    let tells = words.notice && !told.is_empty() && !words.only_counts();
    may_refuse(&words.said, text) || tells && told != normalize_pt(text) && !has_sign(&told, TAKEN)
}

#[derive(Clone, Copy)]
enum Awaits<'a> {
    Nothing,
    /// The field of this Enter goes empty.
    Empty(&'a Entered),
    /// The window says something that it did not say before.
    Tip(&'a WordsShown),
}

/// Whether the window says something that was not in `before`. `None` when nobody can tell.
async fn new_words(shared: &Arc<Mutex<SharedState>>, now: &Scene, before: &WordsShown) -> Option<bool> {
    let client = { shared.lock().await.scene_client.clone() };
    let new = client.words_since(now, before).await?;
    Some(new.iter().any(|words| !words.is_old() && !words.said.trim().is_empty()))
}

/// Waits until the app has reacted and a page that started to load is there. Acting on a page that
/// is on its way out cost a search in real use: the field was "not visible on this window".
/// A stop ends the wait at once, with the last thing seen.
/// What `awaits` says ends it too: a chat may show nothing but an empty field, and a tip is no control.
async fn settle(shared: &Arc<Mutex<SharedState>>, before: &Arc<Scene>, expect: Expect, awaits: Awaits<'_>) -> Arc<Scene> {
    let _time = times::part(shared, Part::Settle).await;
    let started = Instant::now();
    let (halt, epoch) = ({ Arc::clone(&shared.lock().await.halt) }, task_gen(shared).await);
    let stopped = || halt.load(Ordering::Acquire) != epoch;
    let take = |wait: Duration| {
        let look = async move {
            tokio::time::sleep(wait).await;
            let wm = fresh_wm(shared).await;
            read_scene(shared, &wm).await
        };
        or_stopped(look, &stopped)
    };
    let Some(mut scene) = take(FIRST_LOOK).await else { return Arc::clone(before) };
    let patience = Duration::from_millis(match expect {
        Expect::Little => 0,
        Expect::Tip => 400,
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
    let mut empty = 0;
    while !reacted(&scene) && started.elapsed() < patience {
        match awaits {
            Awaits::Nothing => {}
            Awaits::Empty(entered) => {
                // Again and again: a page that refuses the text may put it back.
                let looked = or_stopped(entered.is_empty(shared, &scene), &stopped).await;
                empty = if looked == Some(true) { empty + 1 } else { 0 };
                if empty == EMPTY_LOOKS {
                    return scene;
                }
            }
            Awaits::Tip(words) => {
                if or_stopped(new_words(shared, &scene, words), &stopped).await.flatten() == Some(true) {
                    return scene;
                }
            }
        }
        scene = match take(LOOK_EVERY).await { Some(scene) => scene, None => return scene };
    }
    if !scene.loading && scene.content() == before.content() {
        return scene;
    }
    // Two equal looks in a row, but a page with a clock or a carousel never gets there.
    let give_up = started + Duration::from_secs(6);
    let mut calm_by = Instant::now() + Duration::from_millis(600);
    loop {
        let Some(next) = take(LOOK_EVERY).await else { return scene };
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

pub(crate) const BUTTON_HELD: &str = "refused: the user kept a button of the mouse down, or a menu of another window is open, so nothing was sent";

/// lume-comp looks where the pointer really is right before it presses or scrolls.
pub(crate) const POINTER_ELSEWHERE: &str = "the pointer was over something else than the window of this step, so nothing was pressed or \
     scrolled: look at the screen, and plan it again by what is there now";

/// The same, after part of the step.
pub(crate) const POINTER_LEFT: &str = "part of this step went out and the rest did not, for the pointer was over something else than its \
     window: look at the screen and plan only what is missing, never the whole step again";

/// lume-comp cannot tell a menu from its window: a click beside it may choose an entry, and so does a key. Nor does it
/// tell a menu from the suggestions below a field, so both are named.
pub(crate) const MENU_OPEN: &str = "a menu or a list is open over the window, so nothing was sent. To choose an entry, click on it, by its \
     name or on the picture; for anything else press Escape, which closes it, and try once more";

/// It begins as the one above, for the model may go on from both.
pub(crate) const MENU_STAYED: &str = "a menu or a list is open over the window, and the Escape did not close it, so nothing was sent. Until it is \
     gone only Escape goes out: press it once more, or tell the user that a menu or a list stayed open";

/// The same, with a menu of another window, which may be the user's own: lume-comp is not left to find out.
pub(crate) const MENU_OF_ANOTHER: &str = "refused: a menu of another window is open, and it may be the user's, so nothing was sent";

/// The rest of a batch was worked out before the menu was there.
pub(crate) const MENU_OPENED: &str = "the click opened a menu, and what comes next was chosen before it was there, so \
     that was not done: look at the menu, and then choose";

pub(crate) const TWO_ENTRIES: &str = "the open menu has more than one entry with that name, so nothing was clicked: look at the menu \
     and click on the point of the right one, or tell the user: \"Há mais de uma opção com esse nome no menu. Qual delas?\"";

/// Of a menu that is not over its window nobody knows whose it is.
pub(crate) const MENU_ELSEWHERE: &str = "no window has the keyboard, as while a menu is open, and the point is on none of them, so \
     nothing was clicked. Tell the user: \"Não consigo escolher neste menu. Escolha você, e eu continuo.\"";

pub async fn scene_for_lookup(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Arc<Scene> {
    let (client, built_at) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), st.scene_built_at)
    };
    if let Some(scene) = client.latest().await
        && built_at.is_some_and(|t| t.elapsed() < SCENE_FRESH)
        && focused_window(wm).is_some_and(|w| scene.is_of(w))
    {
        return scene;
    }
    refresh_scene(shared, "lookup").await
}

fn pinned(wm: &WmState, id: &str) -> Result<Pinned, String> {
    Ok(wm.windows.iter().find(|w| w.id == id).map(Pinned::at).ok_or(FRONT_CHANGED)?)
}

async fn aim_at_element(
    shared: &Arc<Mutex<SharedState>>,
    scene: &Scene,
    element: &Element,
    _: &WmState,
    method: &str,
) -> Result<Aimed, String> {
    if element.menu {
        // Its place is from the corner of the menu, and on the window something else is there.
        return aim_visually(shared, scene, &element.name, true).await;
    }
    aim_at_place(shared, scene, element, method).await
}

/// For an element that stands where its app says.
async fn aim_at_place(shared: &Arc<Mutex<SharedState>>, scene: &Scene, element: &Element, method: &str) -> Result<Aimed, String> {
    let client = { shared.lock().await.scene_client.clone() };
    let reveal = Action::Element { element, on: &scene.window_id, touch: Touch::Reveal };
    let brake = Brake::admit(shared, &reveal).await?.brake;
    let wm = &shared.lock().await.wm_state.clone();
    #[cfg(test)]
    if tests::screen().is_some() {
        tests::TOUCHED.with_borrow_mut(|touched| touched.push(element.name.clone()));
        let window = pinned(wm, &scene.window_id)?;
        return Ok(Aimed { point: element.rect.center(), element: Some(element.clone()), method: method.into(), hit_test: "pass", window, menu_of: None, in_menu: false });
    }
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
        window: pinned(wm, &scene.window_id)?,
        menu_of: None,
        in_menu: false,
    })
}

/// Nobody found `target`. A page that told nothing of itself may have it all the same.
fn not_found(scene: &Scene, target: &str) -> String {
    if scene.silent { PAGE_SILENT.into() } else { format!("\"{target}\" is not visible on this window") }
}

pub(crate) const PAGE_SILENT: &str = "the page did not answer yet, so nobody knows what is in it. Nothing was done there";

async fn aim_visually(
    shared: &Arc<Mutex<SharedState>>,
    scene: &Scene,
    description: &str,
    in_menu: bool,
) -> Result<Aimed, String> {
    if in_menu && scene.entries_called(description).count() > 1 {
        return Err(TWO_ENTRIES.into());
    }
    let (config, aimer, comp, arrivals) = {
        let st = shared.lock().await;
        (st.config.clone(), st.aimer.clone(), st.comp.clone(), st.arrivals.clone())
    };
    let started = Instant::now();
    // Reading the tree took a while.
    let wm = &fresh_wm(shared).await;
    let window_id = focused_window(wm).map(|w| w.id.clone());
    if private_tab(scene, &config) {
        return Err("a private tab is open, so Dive does not look".into());
    }
    let frame = picture_of_now(&comp, &arrivals, wm, &config, window_id.as_deref(), Some(AIM_CAPTURE_DIM)).await?;
    // The point is on the window as the picture shows it.
    let sight = frame.sight.clone().ok_or(PICTURE_OLD)?;
    let wm = &sight.windows;
    let capture_ms = started.elapsed().as_millis() as u64;
    // The page behind may have the same words.
    let only_there = "an entry of the menu that is open over the window. The same words anywhere else do not count, \
        and neither does an entry that only looks like it: if it is not in that menu, or there is more than one, it was not found";
    let question = if in_menu { format!("\"{description}\", {only_there}") } else { description.to_string() };
    let aim = {
        let _time = times::part(shared, Part::Aim).await;
        aimer.locate(&config, &frame, &question).await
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
        aim.point.ok_or_else(|| not_found(scene, description))?;
    let x = f64::from(frame.logical_x)
        + ix * f64::from(frame.logical_width) / f64::from(frame.width.max(1));
    let y = f64::from(frame.logical_y)
        + iy * f64::from(frame.logical_height) / f64::from(frame.height.max(1));
    still_good(shared, &sight).await?;
    // When the guess lands on a known widget, use the widget's exact geometry instead. Not with a menu open, which
    // most apps show by no window having the keyboard: it is over the widget.
    let client = { shared.lock().await.scene_client.clone() };
    if focused_window(wm).is_some()
        && let Some(element) = client.element_under(scene, wm, (x, y)).await
        && let Ok(aimed) =
            aim_at_place(shared, scene, &element, &format!("vision:{}+snap", aim.model)).await
    {
        return Ok(aimed.by_picture(&sight));
    }
    let window = match focused_window(wm) {
        Some(front) => Pinned::at(front),
        // As with a point that the model gives itself: a menu of GTK leaves no window with the keyboard, and what
        // of it is over its window is taken for that one.
        None => {
            let on = Pinned::for_ops(wm, &config, &[DiveInputOp::PointerMoveAbs { x, y }]);
            Pinned { in_front: false, ..on.map_err(|err| if err == NO_FRONT { MENU_ELSEWHERE.into() } else { err })? }
        }
    };
    let aimed = Aimed {
        point: (x, y),
        element: None,
        method: format!("vision:{}", aim.model),
        hit_test: "unknown",
        window,
        menu_of: None,
        in_menu: false,
    };
    Ok(aimed.by_picture(&sight))
}

/// Before anything is done by a picture that some time was spent on. What goes out by it is checked again. Gives
/// back the windows of now.
async fn still_good(shared: &Arc<Mutex<SharedState>>, sight: &Sight) -> Result<WmState, String> {
    let wm = fresh_wm(shared).await;
    if sight.outdated(&wm, &shared.lock().await.arrivals) { Err(PICTURE_OLD.into()) } else { Ok(wm) }
}

/// The last screen that was read of the window in front.
async fn last_scene(shared: &Arc<Mutex<SharedState>>) -> Option<Arc<Scene>> {
    #[cfg(test)]
    if let Some(screen) = tests::seen() {
        return Some(screen);
    }
    let client = { shared.lock().await.scene_client.clone() };
    client.latest().await
}

/// [`SceneClient::shows_menu`], for `brake.rs`. It ends soon: a click waits for it.
pub(crate) async fn lists_a_menu(client: &SceneClient, win: &WmWindow, wm: &WmState) -> Option<bool> {
    #[cfg(test)]
    tests::MENUS_ASKED.with(|asked| asked.set(asked.get() + 1));
    #[cfg(test)]
    if let Some(screen) = tests::seen() {
        return Some(screen.menu_open() && screen.window_id == win.id);
    }
    tokio::time::timeout(Duration::from_millis(300), client.shows_menu(win, wm)).await.ok().flatten()
}

/// A point of a picture with a menu in it is on the window underneath once the menu is gone.
async fn look_at_menu(shared: &Arc<Mutex<SharedState>>, mut aimed: Aimed) -> Result<Aimed, String> {
    let Some(seen) = aimed.window.seen.clone() else { return Ok(aimed) };
    let listed = last_scene(shared).await.is_some_and(|scene| scene.menu_open() && scene.window_id == aimed.window.id);
    // What our own click closed is no news.
    if listed && !seen.confirmed() && !scene_now(shared).await.menu_open() {
        return Err(PICTURE_OLD.into());
    }
    aimed.in_menu = listed || focused_window(&seen.windows).is_none();
    Ok(aimed)
}

async fn resolve(
    shared: &Arc<Mutex<SharedState>>,
    target: &Target,
    space: Option<&str>,
) -> Result<Aimed, String> {
    let started = Instant::now();
    let wm = fresh_wm(shared).await;
    let app = focused_window(&wm).map(|w| w.app_id.clone()).unwrap_or_default();
    let outcome = match resolve_inner(shared, target, space, &wm).await {
        Ok(aimed) => look_at_menu(shared, aimed).await,
        failed => failed,
    };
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
        let (point, label, on) = {
            let st = shared.lock().await;
            let (point, label) = st.marks.point(id, target.cell, window)?;
            (point, label, st.marks.window())
        };
        let sight = on.seen.clone().ok_or(PICTURE_OLD)?;
        if target.cell.is_none() {
            // A mark on a known button clicks the button itself. A cell is never a button.
            let scene = scene_for_lookup(shared, wm).await;
            // Reading it takes a while, and an element is asked to show itself before the input is checked.
            let wm = &still_good(shared, &sight).await?;
            // The button is looked for where the mark is by now, for the window may have moved.
            let (dx, dy) = on.moved(wm)?;
            if focused_window(&sight.windows).is_some()
                && let Some(element) = client.element_under(&scene, wm, (point.0 + dx, point.1 + dy)).await
                && element.rect.w * element.rect.h < 60_000.0
                && let Ok(aimed) = aim_at_element(shared, &scene, &element, wm, "look+snap").await
            {
                return Ok(aimed.by_picture(&sight));
            }
        }
        let method = if target.cell.is_some() { "look:cell" } else { "look:mark" };
        trace::emit("aim.mark", json!({ "id": id, "label": label, "point": point }));
        return Ok(Aimed { point, element: None, method: method.into(), hit_test: "unknown", window: on, menu_of: None, in_menu: false });
    }
    if let Some(id) = target.element {
        let known = client.lookup(id).await;
        #[cfg(test)]
        let known = known.or_else(|| tests::screen().and_then(|scene| scene.find(id).cloned().map(|element| (scene, element))));
        match known {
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
                    Err(err) if element.menu || err.contains("covered") || err.contains("closed") || [FRONT_CHANGED, GO_FIRST].contains(&err.as_str()) => return Err(err),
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
        let mut scene = scene_for_lookup(shared, wm).await;
        if scene.menu_open() {
            // It may have closed since.
            scene = Box::pin(scene_now(shared)).await;
        }
        // What is behind an open menu may have the name of an entry, and takes no click while it is open.
        let in_menu = scene.menu_open() && scene.entries_called(text).next().is_some();
        if !in_menu && let Some(element) = scene.find_by_name(text).filter(|e| !e.menu).cloned() {
            match aim_at_element(shared, &scene, &element, wm, "name").await {
                Err(err) if !err.contains("covered") && ![FRONT_CHANGED, GO_FIRST].contains(&err.as_str()) => {
                    log::debug!("name match for '{text}' failed ({err}); trying vision");
                }
                other => return other,
            }
        }
        if scene.menu_open() && !in_menu {
            // The picture would find it on the page, under the menu or beside it.
            return Err(MENU_OPEN.into());
        }
        return aim_visually(shared, &scene, text, in_menu).await;
    }
    if let Some((mut x, mut y)) = target.point {
        let space = space.map(|space| space.trim().to_ascii_lowercase());
        let space = space.as_deref();
        let (capture, looked) = {
            let st = shared.lock().await;
            (st.last_capture, st.last_look.clone())
        };
        match (space, capture) {
            (Some("global"), _) => {}
            (_, Some(cap)) => remap_point(&cap, space, &mut x, &mut y),
            (_, None) => return Err("coordinates need a dive_see capture first".into()),
        }
        let on = [DiveInputOp::PointerMoveAbs { x, y }];
        // A point of a picture is for the window that was there, wherever that one is now. Who does not say what
        // the point is of got it from the picture.
        let of_picture = space != Some("global");
        let config = { shared.lock().await.config.clone() };
        // Nobody knows on which window a point is when the picture is from between two states.
        let then = if of_picture { Some(looked.ok_or(PICTURE_OLD)?) } else { None };
        let screen = then.as_ref().map_or(wm, |sight| &sight.windows);
        let mut window = Pinned::for_ops(screen, &config, &on)?;
        if then.is_some() {
            // A click of ours may have brought another one in front since, so it need not be there.
            window.in_front = false;
        }
        // A menu that was seen is of the window that was in front there.
        let menu_of = focused_window(screen).filter(|w| w.id != window.id).map(Pinned::menu_of);
        let aimed = Aimed {
            point: (x, y),
            element: None,
            method: format!("coords:{}", space.unwrap_or("auto")),
            hit_test: "unknown",
            window,
            menu_of,
            in_menu: false,
        };
        return Ok(match &then {
            Some(sight) => aimed.by_picture(sight),
            None => aimed,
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
async fn send(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp], only: &Pinned) -> Result<(), String> {
    try_send(shared, ops, only).await.map_err(|err| err.said)
}

/// [`send`], and how much of it went out when it fails.
async fn try_send(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp], only: &Pinned) -> Result<(), NotSent> {
    let started = Instant::now();
    let outcome = dispatch(shared, ops, only).await;
    trace::emit(
        "input.sent",
        json!({
            "backend": outcome.as_ref().ok(),
            "ops": trace::without_typing(&json!(ops)),
            "ms": started.elapsed().as_millis() as u64,
            "error": outcome.as_ref().err().map(|err| &err.said),
        }),
    );
    outcome.map(|_| ())
}

/// Sends `op`, which is on the point of `aimed`. Where a menu of the window in front is over the one beside, that
/// one is turned down with nothing sent, and lume-comp takes the point for the window of the menu, for no other.
/// `aimed` then says which one got it: what comes next is for that one.
///
/// While the user holds a button of the mouse lume-comp turns everything down. That is waited for, as a window that
/// moves is. Each try is checked anew, so what the user let go of somewhere else leaves the picture old.
async fn send_at(shared: &Arc<Mutex<SharedState>>, op: DiveInputOp, aimed: &mut Aimed) -> Result<(), String> {
    const HELD_WITHIN: Duration = if cfg!(test) { Duration::from_millis(600) } else { Duration::from_secs(4) };
    let ops = [op];
    let by = Instant::now() + HELD_WITHIN;
    // The window beside may be none of the request, and is not asked then: only a menu over it is.
    let front = aimed.menu_of.clone();
    if front.is_none() {
        let st = shared.lock().await;
        // The menu of a GTK app takes the keyboard from every window, and nobody can say whose it is.
        if focused_window(&st.wm_state).is_none() && !st.may_act_on(&aimed.window.id) {
            return Err(MENU_OPEN.into());
        }
    }
    let only_a_menu = front.is_some() && !shared.lock().await.may_act_on(&aimed.window.id);
    loop {
        let mut sent = match &front {
            Some(front) if only_a_menu => try_send(shared, &ops, front).await,
            _ => try_send(shared, &ops, &aimed.window).await,
        };
        if only_a_menu {
            match &sent {
                Ok(()) => aimed.window = Pinned::anywhere(&front.as_ref().expect("asked").id),
                // No menu is there, so it was for that window.
                Err(NotSent { surely_nothing: true, reason: Some(DiveReason::PointerElsewhere), .. }) => sent = try_send(shared, &ops, &aimed.window).await,
                Err(_) => {}
            }
        } else if let (Err(NotSent { surely_nothing: true, reason: Some(DiveReason::PointerGrabbed | DiveReason::PointerElsewhere), .. }), Some(front)) =
            (&sent, front.clone())
        {
            sent = try_send(shared, &ops, &front).await;
            if sent.is_ok() {
                aimed.window = Pinned::anywhere(&front.id);
            }
        }
        match sent {
            Err(NotSent { surely_nothing: true, reason: Some(DiveReason::PointerGrabbed), .. }) => {
                // lume-comp has one word for a button that is down and for a menu; its last snapshot shows an open menu.
                // That one is not waited for: only the user closes it.
                {
                    let mut st = shared.lock().await;
                    if let Some(of) = st.wm_state.popup_window.clone().flatten().filter(|of| *of != aimed.window.id) {
                        return Err(st.meets_menu_of(&of).into());
                    }
                }
                if Instant::now() >= by {
                    return Err(BUTTON_HELD.into());
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            Err(NotSent { surely_nothing: true, reason: Some(DiveReason::PointerElsewhere), .. }) => return Err(POINTER_ELSEWHERE.into()),
            Err(NotSent { went: Went::Part { .. }, reason: Some(DiveReason::PointerElsewhere), .. }) => return Err(POINTER_LEFT.into()),
            sent => return sent.map_err(|err| err.said),
        }
    }
}

async fn windows_now(shared: &Arc<Mutex<SharedState>>) -> Vec<(String, u32)> {
    shared.lock().await.wm_state.windows.iter().map(|w| (w.id.clone(), w.pid)).collect()
}

/// Whether the window `id` has the keyboard because of a click on `clicked`: it is that one, or another of the same
/// app that was not there before. One that just came up in front is nobody's to type in.
fn is_of_the_click(wm: &WmState, id: &str, clicked: &str, known: &[(String, u32)]) -> bool {
    let of = |id: &str| known.iter().find(|(old, _)| old == id).map(|(_, pid)| *pid);
    let now = wm.windows.iter().find(|w| w.id == id).map(|w| w.pid).filter(|pid| *pid != 0);
    id == clicked || of(id).is_none() && now.is_some() && now == of(clicked)
}

async fn press(
    shared: &Arc<Mutex<SharedState>>,
    aimed: &mut Aimed,
    button: DiveMouseButton,
    count: u8,
) -> Result<(), String> {
    send_at(shared, click_op(aimed.point, button, count), aimed).await
}

fn click_op((x, y): (f64, f64), button: DiveMouseButton, count: u8) -> DiveInputOp {
    DiveInputOp::PointerClick { x: Some(x), y: Some(y), button, count }
}

/// Confirms that typing will reach `element`. If focus did not arrive, asks the app for it: a
/// second click in the same place would be a double click, which maximizes a window by its titlebar.
/// With another window than `window` in front there is nothing to wait for, nor to ask: the elements that are
/// listed are of the one that was in front already.
async fn ensure_focus(
    shared: &Arc<Mutex<SharedState>>,
    window: &Pinned,
    element: &Element,
) -> Result<(), String> {
    let client = { shared.lock().await.scene_client.clone() };
    let started = Instant::now();
    let mut focused = client.wait_focused(element, Duration::ZERO).await;
    if !focused {
        if focused_window(&fresh_wm(shared).await).is_none_or(|front| front.id != window.id) {
            return Err(FRONT_CHANGED.into());
        }
        focused = client.wait_focused(element, FOCUS_TIMEOUT).await;
    }
    let mut retried = false;
    if !focused {
        retried = true;
        let focus = Action::Element { element, on: &window.id, touch: Touch::Focus };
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

/// How long to look at a field that is being typed into.
struct Patience {
    /// With nothing new in it for this long, what it holds is all there will be.
    still: Duration,
    /// In all, however it grows.
    most: Duration,
    between: Duration,
    /// Once it is there it is looked at again after this: the tree shows a text before the page has done anything with it.
    stays: Duration,
}

/// How long a text has to stay in its field before an Enter goes after it.
const STAYS: Duration = Duration::from_millis(80);

fn is_enter(step: &Step) -> bool {
    matches!(step, Step::Keys { keys } if ["enter", "return", "kp_enter"].contains(&keys.join("+").trim().to_lowercase().as_str()))
}

/// From here on a text is long: it takes its app a while to put it on the screen.
const LONG: usize = 500;

/// Turned down before any of the text is typed.
const LINE_BREAK: &str = "a line break here is an Enter, which sends the text up to there in a conversation, so nothing was typed. \
     If the user asked for lines, a list or paragraphs, do NOT put it all in one line: answer that it could not be written \
     here. Only when they did not, write it without line breaks";

/// Whether Enter may also go where nothing on the screen can be read. The rule of the 22nd of December:
/// it stands while no letter is ever missing there. With `false`, only a text that was read is sent.
const BLIND_ENTER: bool = true;

/// What is known of a text that was typed, before Enter sends it.
#[derive(Debug, Clone, Copy)]
struct Typed {
    /// The field was read, and all of the text is in it.
    read: bool,
    /// And nothing else is: it took the place of what was there, or there was nothing.
    alone: bool,
    /// The window has no accessibility at all. One that was slow to answer has.
    no_tree: bool,
    letters: usize,
}

/// The one place that decides whether Enter may follow a text: when all of it is in sight, or, in a window
/// that says nothing of itself, when it is short. A key that lume-comp did not confirm is an error before
/// this, and the Enter goes to the window the text went to, or to none.
fn enter_may_follow(typed: Typed, blind: bool) -> bool {
    typed.read || blind && typed.no_tree && typed.letters < LONG
}

/// Another window took the keyboard, and the text is in the one before.
fn left_written(err: String) -> String {
    if err == FRONT_CHANGED { CHECK_BEFORE_ENTER.into() } else { err }
}

impl Patience {
    /// A long text takes its app seconds to put on the screen: 20 000 characters took five to seven
    /// (F89). A short one waits no longer than it ever did, and none for minutes.
    fn of(text: &str) -> Self {
        const AT_MOST: Duration = Duration::from_secs(30);
        let length = text.chars().count();
        if length < LONG {
            return Self { still: TEXT_TIMEOUT, most: TEXT_TIMEOUT, between: Duration::from_millis(15), stays: Duration::ZERO };
        }
        let letters = u32::try_from(length).unwrap_or(u32::MAX);
        // A page that is busy with its keys says nothing new of the field until it is through with them: 5000
        // letters, and 5 s of the same 8 on the screen.
        let still = (TEXT_TIMEOUT * 3 + Duration::from_millis(1).saturating_mul(letters)).min(Duration::from_secs(10));
        Self { still, most: (TEXT_TIMEOUT * 3 + Duration::from_micros(600).saturating_mul(letters)).max(still + TEXT_TIMEOUT).min(AT_MOST), between: Duration::from_millis(100), stays: Duration::ZERO }
    }
}

/// What a field holds once it was looked at for as long as it takes.
#[derive(Debug, PartialEq, Eq)]
enum Field {
    Holds(String),
    /// It stopped growing with something else in it.
    Differs(String),
    /// It is empty, shows less of the text than it did, or only its end: the page took the rest, or lost it. With what is left.
    Gone(String),
    /// It shows the beginning, and never showed more: the first box of a code, or a field that takes no more.
    Begins(String),
    /// The time ran out while it still grew, or while it did not answer.
    Growing,
    /// It does not say.
    Unread,
    Stopped,
}

/// Waits for `work`, and no longer than until `stopped`.
async fn or_stopped<T>(work: impl Future<Output = T>, stopped: &impl Fn() -> bool) -> Option<T> {
    let stop = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        done = work => Some(done),
        () = stop => None,
    }
}

/// Whether a field shows nothing but the form of what goes into it: "___-___", "R$ 0,00".
fn is_only_a_mask(shown: &str) -> bool {
    let money = |word: &str| ["r", "us", "brl", "usd", "eur"].contains(&word.to_lowercase().as_str());
    shown.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).all(|word| word.chars().all(|c| c == '0') || money(word))
}

async fn watch_field<F: Future<Output = Option<String>>>(
    read: &impl Fn() -> F,
    holds: &impl Fn(&String) -> bool,
    stopped: &impl Fn() -> bool,
    patience: &Patience,
    // It was read before the text went in: silence is an app that is busy with it.
    reads: bool,
    text: &str,
) -> Field {
    let began = Instant::now();
    let mut grew = began;
    let (mut length, mut whole) = (None, None::<Instant>);
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let (typed, mut most, mut fewer) = (letters(text), 0, false);
    loop {
        if stopped() {
            return Field::Stopped;
        }
        let Some(read) = or_stopped(read(), stopped).await else { return Field::Stopped };
        let Some(shown) = read else {
            if !reads && length.is_none() {
                return Field::Unread;
            }
            if began.elapsed() >= patience.most {
                return Field::Growing;
            }
            or_stopped(tokio::time::sleep(patience.between), stopped).await;
            continue;
        };
        if holds(&shown) {
            // From when it is there: a page that is busy shows it late, and does something with it later still.
            let left = patience.stays.saturating_sub({ let seen = whole.get_or_insert_with(Instant::now).elapsed(); if neg(119) { began.elapsed() } else { seen } });
            if left.is_zero() {
                return Field::Holds(shown);
            }
            length = Some(shown.chars().count());
            or_stopped(tokio::time::sleep(left), stopped).await;
            continue;
        }
        let now = shown.chars().count();
        let part = letters(&shown);
        // It was all there: whatever it shows now, the page has had the text, and typed again it would have it twice.
        fewer |= !neg(118) && whole.is_some() || part.chars().count() < most;
        if typed.contains(&part) {
            most = most.max(part.chars().count());
        }
        if length.is_some_and(|before| now > before) {
            grew = Instant::now();
        }
        // One slow reading does not tell that it stopped: two that show the same do.
        let same = length.replace(now) == Some(now);
        let empty = |s: &str| s.trim().is_empty() || !neg(106) && !typed.is_empty() && is_only_a_mask(s);
        // Letters still come, one by one: typed again now, both would be there.
        const STILL_COMING: Duration = Duration::from_millis(150);
        let coming = part.len() < typed.len() && !part.is_empty() && typed.starts_with(&part) && !fewer && !neg(102) && grew > began && grew.elapsed() < STILL_COMING;
        // An app that is slow with a short text. One that took it never showed anything either, so not for long.
        const SLOW_APP: Duration = Duration::from_millis(1500);
        let nothing_yet = most == 0 && !fewer && empty(&shown) && !text.trim().is_empty();
        if patience.most == patience.still && (coming || nothing_yet) && began.elapsed() < SLOW_APP && !neg(108) {
            or_stopped(tokio::time::sleep(patience.between), stopped).await;
            continue;
        }
        // A short text has one limit for both, and is judged by what it holds.
        if same && grew.elapsed() >= patience.still || began.elapsed() >= patience.most && patience.most == patience.still {
            if coming {
                return Field::Growing;
            }
            // What is left of it too: the last word after a comma, the first box of a code. Somebody has the rest.
            let gone = !text.trim().is_empty() && (!neg(118) && whole.is_some() || empty(&shown) || !typed.is_empty() && !neg(101) && (fewer || typed.contains(&part)));
            return match gone && !neg(98) {
                true if !fewer && !empty(&shown) && typed.starts_with(&part) => Field::Begins(shown),
                true => Field::Gone(shown),
                false => Field::Differs(shown),
            };
        }
        if began.elapsed() >= patience.most {
            return Field::Growing;
        }
        or_stopped(tokio::time::sleep(patience.between), stopped).await;
    }
}

/// `err` with what was done before it. A stop of the user says nothing more.
fn after_text(done: &str, err: String) -> String {
    if err == STOPPED { err } else { format!("{done}: {err}") }
}

/// The most that lume-comp takes in one batch, in bytes.
const TEXT_BATCH: usize = 8192;

/// `text` in pieces of up to [`TEXT_BATCH`], and at least one. What is read as one character (an emoji made of
/// several, a letter and its accent, CR LF) stays in one piece.
fn in_parts(text: &str) -> Vec<&str> {
    let (mut parts, mut rest) = (Vec::new(), text);
    while rest.len() > TEXT_BATCH {
        let whole = rest.grapheme_indices(true).map(|(at, _)| at).take_while(|at| *at <= TEXT_BATCH).last();
        // One character longer than a batch is no text; it still goes.
        let at = whole.filter(|at| *at > 0).or_else(|| (1..=TEXT_BATCH).rev().find(|at| rest.is_char_boundary(*at)));
        let (part, more) = rest.split_at(at.unwrap_or(rest.len()));
        parts.push(part);
        rest = more;
    }
    parts.push(rest);
    parts
}

const ENTER_LEFT: &str = "the text was typed, but Enter was not pressed";

/// What to say when the Enter after a whole text fails.
fn enter_failed(err: &NotSent) -> String {
    match err.went {
        _ if err.why == STOPPED => err.why.clone(),
        Went::Unknown => format!(
            "the text was typed, and it is not known whether Enter was pressed: look at the screen before pressing it again ({})",
            err.why
        ),
        Went::Nothing | Went::Part { .. } => format!("{ENTER_LEFT}: {}", err.why),
    }
}

/// What to say when a batch with a part of a text fails: `gone` characters of the parts before it are typed.
fn text_failed(err: NotSent, gone: u64) -> String {
    let typed = match err.went {
        _ if err.why == STOPPED => return err.why,
        Went::Unknown if gone > 0 => {
            return format!(
                "the first {gone} characters of the text were typed, and it is not known whether the rest was: \
                 look at the screen before typing again ({})",
                err.why
            );
        }
        Went::Unknown | Went::Nothing if gone == 0 => return err.said,
        Went::Unknown | Went::Nothing => 0,
        Went::Part { typed, .. } => typed,
    };
    match gone + typed {
        0 => err.said,
        gone => format!("the first {gone} characters of the text were typed and the rest was not, so do not type it all again: {}", err.why),
    }
}

/// Types all of `text` in `window`, with a key before it. A long one goes in several batches, each for
/// the same window: once that one is not in front the rest does not go, and the error says how much did.
async fn type_all(
    shared: &Arc<Mutex<SharedState>>,
    before: Option<DiveInputOp>,
    text: &str,
    window: &Pinned,
) -> Result<(), String> {
    let mut before = before;
    let mut gone = 0u64;
    for part in in_parts(text) {
        let typing = DiveInputOp::TypeText { text: part.to_string() };
        let ops: Vec<DiveInputOp> = before.take().into_iter().chain([typing]).collect();
        try_send(shared, &ops, window).await.map_err(|err| text_failed(err, gone))?;
        gone += part.chars().count() as u64;
    }
    Ok(())
}

/// Whether a text takes the place of what the field holds: in those of a single line only, and never in an editor.
///
/// Qt says neither of its fields. One in a program of its own, as high as a line and with no line break in what it `shows`,
/// is of a single line too. In a page it may be the draft of a conversation, and so it may wherever the request `sends`.
fn replaces(element: &Element, shows: Option<&str>, sends: bool) -> bool {
    const A_LINE: f64 = 44.0;
    let state = |bit: u32| element.states >> bit & 1 == 1;
    let looks = || !neg(179) && (!sends || neg(178)) && (element.page.is_none() || neg(181)) && element.role == "entry" && (element.rect.h <= A_LINE || neg(180)) && shows.is_some_and(|shows| !has_lines(shows) || neg(182));
    (!state(STATE_MULTI_LINE) || neg(184)) && (state(STATE_SINGLE_LINE) || looks())
}

/// Whether a field that shows `shown` holds `text` and nothing else.
fn is_alone(shown: &str, text: &str) -> bool {
    shown.split_whitespace().eq(text.split_whitespace())
}

fn has_letters(shown: &str) -> bool {
    shown.contains(char::is_alphanumeric)
}

/// A text of signs alone, as an emoji. Not the ones of a mask.
fn has_signs(shown: &str) -> bool {
    shown.chars().any(|c| c >= '\u{2190}' && !c.is_whitespace() && c != '\u{feff}' && c != '\u{fffc}')
}

/// What a field shows with the text in it.
struct Written {
    shown: String,
    /// Something else is there too: `Some` with what was there before, where that could be read.
    added: bool,
    before: Option<String>,
    /// It took the place of whatever was there.
    replaced: bool,
}

/// Types into a focused field of `window` and reads it back, so a wrong text is never submitted. Gives what the
/// field shows, with the text in it, or nothing: a password is never read, and some fields cannot be.
async fn type_into(
    shared: &Arc<Mutex<SharedState>>,
    window: &Pinned,
    element: &Element,
    text: &str,
    enters: bool,
) -> Result<Option<Written>, String> {
    let client = { shared.lock().await.scene_client.clone() };
    let secret = element.is_password();
    let select_all = || DiveInputOp::KeyCombo { keys: vec!["ctrl".into(), "a".into()] };

    // A password is not read before either.
    let before = if secret { None } else { client.read_text(element).await };
    let empty = before.as_ref().is_some_and(String::is_empty);
    let says_so = replaces(element, None, true);
    let looks_so = !says_so && !empty && replaces(element, before.as_deref(), enters || shared.lock().await.is_message());
    // The value of a cell is more than what one asks to be typed into it.
    let replace = says_so || looks_so && (neg(183) || !client.in_a_table(element).await);
    type_all(shared, (replace && !empty).then(select_all), text, window).await?;
    if secret {
        return Ok(None);
    }

    let started = Instant::now();
    let mut retried = false;
    let (halt, epoch) = ({ Arc::clone(&shared.lock().await.halt) }, task_gen(shared).await);
    let stopped = || halt.load(Ordering::Acquire) != epoch;
    let patience = Patience { stays: if enters && !neg(116) { STAYS } else { Duration::ZERO }, ..Patience::of(text) };
    let read = || {
        let (client, element) = (client.clone(), element.clone());
        async move { client.read_text(&element).await }
    };
    let holds = |shown: &String| holds_text(shown, text, replace);
    let shown = loop {
        match watch_field(&read, &holds, &stopped, &patience, before.is_some(), text).await {
            Field::Stopped => return Err(STOPPED.into()),
            // It is still coming in: nobody can say yet, and typing again would double it.
            Field::Growing => {
                trace::emit("text.checked", json!({ "element": element.name, "verified": null, "growing": true, "ms": started.elapsed().as_millis() as u64 }));
                return Ok(None);
            }
            // Nothing is typed again there, and what is in it is told as it is.
            Field::Begins(shown) if !replace => break Some(shown),
            // Typed again, it would be in the conversation twice, or in the race.
            Field::Gone(left) | Field::Begins(left) => {
                trace::emit("text.checked", json!({ "element": element.name, "verified": null, "gone": true, "retried": retried, "ms": started.elapsed().as_millis() as u64 }));
                shared.lock().await.text_is_unsure(true);
                let now = if is_only_a_mask(&left) { "is empty now" } else { "holds only a part of it now" };
                return Err(format!("{GONE}{now}{GONE_WHERE}"));
            }
            Field::Unread => break None,
            Field::Holds(shown) => break Some(shown),
            Field::Differs(shown) if retried || !replace && !neg(98) => break Some(shown),
            Field::Differs(_) => {}
        }
        retried = true;
        type_all(shared, Some(select_all()), text, window).await.map_err(|err| match err {
            err if err == FRONT_CHANGED => left_written(err),
            err => after_text("the text was typed but not as asked, and then", err),
        })?;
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
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let written = |shown: String| {
        let (now, all) = (letters(&shown), letters(text).chars().count());
        // The hint of a field is gone with the first letter: what is still there is a text.
        let still = |old: &str| if neg(176) { !old.is_empty() } else if has_letters(old) { now.contains(&letters(old)) && now.chars().count() > all } else { !neg(175) && has_signs(old) && shown.contains(old.trim()) };
        let added = !replace && before.as_deref().map_or(now.chars().count() > all, still);
        Written { added, before, replaced: replace && !empty, shown }
    };
    error.map_or(Ok(shown.map(written)), Err)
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

/// The end of the line of a text that did not take the place of what was there.
pub(crate) const ADDED: &str = ", added to what was written there already";
/// The same for one that did.
pub(crate) const REPLACED: &str = ", in the place of what was written there";
/// A text of the user is in the field too, and nobody asked for that one to go.
pub(crate) const DRAFT_LEFT: &str = "the text was added to a draft that was in the field already, so Enter was not pressed: the user has to look at it and send it";

fn typed_line(submit: bool) -> String {
    if submit { "typed the text and pressed Enter".into() } else { "typed the text".into() }
}

fn has_lines(text: &str) -> bool {
    text.contains(['\n', '\r'])
}

/// Whether nothing of `text` was sent when its step failed with `err`. With lines nobody knows: each of them may
/// have been an Enter.
fn only_enter_is_missing(err: &str, text: &str) -> bool {
    let left = [CHECK_BEFORE_ENTER, DRAFT_LEFT, ENTER_LEFT, GONE].iter().any(|left| err.starts_with(left)) || err.starts_with('"') && (err.ends_with(NOT_PRESSED) || err.ends_with(THERE));
    left && !has_lines(text)
}

/// The text went out and is no longer in its field. It says neither that it worked nor that it failed.
pub(crate) const GONE: &str = "the text was typed, and its field ";
const GONE_WHERE: &str = ": the page may have taken it, or lost it. Look at what the screen says of it, and do not type it again; Enter was not pressed";

/// The end of an error after which nobody has to ask whether the Enter went out.
const NOT_PRESSED: &str = "; Enter was not pressed";
const THERE: &str = " characters there)";

/// The error when a field does not hold what was typed. What it shows is not repeated: it may be
/// what was typed, or a secret of its own, and the error goes to the model and the trace.
fn not_shown(field: &str, shown: &str) -> String {
    format!(
        "\"{field}\" does not show the requested text ({}{THERE}{NOT_PRESSED}",
        shown.chars().count()
    )
}

/// The next step may go on there: the model gets that window with the answer.
const CLICK_OPENED: &str = "the click was done, but another window came in front, so the text was not typed. \
     If that is the window for it, type there in the next step";

/// The address bar takes only addresses. The text is not repeated (R2-B7).
const ADDRESS_BAR_ONLY: &str = "the address bar only takes the address of a site, like mercadolivre.com.br, \
     and that text is not one. To search, use the search field of the site";

/// Whether an element has the keyboard and takes no text. A scene lists only what can be operated, so
/// that is a button, a link, an item of a menu: never the page itself.
fn is_no_place_for_text(element: &Element) -> bool {
    const FOCUSED: u32 = 12;
    element.states >> FOCUSED & 1 == 1 && !element.is_editable()
}

/// The text field that got the keyboard after a click on something that is not one: the label of a
/// field, or a point the visual specialist found.
/// With the window that was in front then. When `want` is the only one it may be, others are given the time to
/// make room for it.
async fn field_after_click(shared: &Arc<Mutex<SharedState>>, want: Option<&str>) -> (Option<Pinned>, Option<Element>) {
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    loop {
        let wm = fresh_wm(shared).await;
        let window = focused_window(&wm).map(|w| Pinned::anywhere(&w.id));
        let right = |window: &Option<Pinned>| want.is_none() || window.as_ref().map(|w| w.id.as_str()) == want;
        let scene = read_scene(shared, &wm).await;
        if scene.elements.is_empty() {
            // No tree to ask: give the app time to move the focus, and see where it went.
            tokio::time::sleep(Duration::from_millis(140)).await;
            let now = focused_window(&fresh_wm(shared).await).map(|w| Pinned::anywhere(&w.id));
            if now == window && right(&now) || Instant::now() >= deadline {
                return (now, None);
            }
            continue;
        }
        if let Some(field) = scene.focused_field().filter(|_| right(&window)) {
            return (window, Some(field.clone()));
        }
        if Instant::now() >= deadline {
            return (window, None);
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

/// The window for a step that names no place and comes after another one: the one of `kept` or, when `opens`, a new
/// one that it opened. Waits a moment for it to be in front, where a click may have to bring it. For any other the
/// model looks again.
///
/// `escape`: it is one, which a menu of that window takes while no window is in front.
async fn follow(shared: &Arc<Mutex<SharedState>>, kept: &Kept, opens: bool, escape: bool, known: &[(String, u32)]) -> Result<Pinned, String> {
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    let epoch = task_gen(shared).await;
    loop {
        let wm = fresh_wm(shared).await;
        if is_over(shared, epoch).await {
            return Err(STOPPED.into());
        }
        let front = focused_window(&wm).filter(|w| w.id == kept.window.id || opens && is_of_the_click(&wm, &w.id, &kept.window.id, known));
        if let Some(front) = front {
            return Ok(Pinned::at(front));
        }
        if escape && let Some(owner) = menu_owner(&wm).filter(|w| w.id == kept.window.id) {
            return Ok(Pinned::anywhere(&owner.id));
        }
        if Instant::now() >= deadline {
            return Err(held_by_a_menu(&mut *shared.lock().await, Some(&kept.window.id)).unwrap_or(FRONT_CHANGED).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether the task of `epoch` was stopped: it waits for nothing more.
async fn is_over(shared: &Arc<Mutex<SharedState>>, epoch: u64) -> bool {
    shared.lock().await.halt.load(Ordering::Acquire) != epoch
}

/// A key or an Enter may close the dialog that a step before opened. Once it is gone, what comes next is for the
/// window it came from, when that one has the keyboard again.
async fn back_from_a_dialog(shared: &Arc<Mutex<SharedState>>, opened: Option<&(String, String)>, kept: Option<Kept>) -> Option<Kept> {
    let kept = kept?;
    let Some((dialog, from)) = opened.filter(|(dialog, _)| *dialog == kept.window.id) else { return Some(kept) };
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    let epoch = task_gen(shared).await;
    loop {
        let wm = fresh_wm(shared).await;
        let front = focused_window(&wm).map(|w| w.id.as_str());
        if front == Some(from) && !wm.windows.iter().any(|w| w.id == *dialog) {
            return Some(Kept::at(&Pinned::anywhere(from), false));
        }
        // Between the two nobody has the keyboard for a moment.
        if front.is_some() || Instant::now() >= deadline || is_over(shared, epoch).await {
            return Some(kept);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// How long a dialog may take to open.
const DIALOG_WITHIN: Duration = Duration::from_secs(1);

/// Whether these are the keys of a dialog or a new window in most programs: open, save, print, new. What comes next is
/// for it, and would go to the document while it is not there yet.
fn asks_for_a_window(keys: &[String]) -> bool {
    let is = |key: &String, any: &[&str]| any.contains(&key.trim().to_lowercase().as_str());
    keys.last().is_some_and(|key| is(key, &["o", "s", "p", "n"])) && keys.iter().any(|key| is(key, &["ctrl", "control"]))
}

/// Waits for the window that a shortcut asked for. Without one the next step stays where it was.
async fn let_it_come(shared: &Arc<Mutex<SharedState>>, kept: Option<&Kept>) {
    let Some((kept, by)) = kept.and_then(|kept| Some((kept, kept.comes_by?))) else { return };
    let epoch = task_gen(shared).await;
    while Instant::now() < by && !is_over(shared, epoch).await && focused_window(&fresh_wm(shared).await).is_some_and(|front| front.id == kept.window.id) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether a key may open a window: a shortcut, or one that presses what has the keyboard. Moving about does not, and
/// neither do the shortcuts that every program has for the text and the page: a window that comes up right then is of
/// something else, as a call.
fn may_open_a_window(keys: &[String]) -> bool {
    let key = |key: &String| key.trim().to_lowercase();
    if edits(&keys.iter().map(key).collect::<Vec<_>>()) {
        return false;
    }
    let presses = |key: &str| ["enter", "return", "kp_enter", "space"].contains(&key) || key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok());
    keys.iter().rev().skip(1).any(|k| key(k) != "shift") || keys.last().is_some_and(|k| presses(&key(k)))
}

/// Whether these are Ctrl and a key that works on the text or the page in the window: select, copy, find, go to the
/// address bar. With Shift only the ones that do the same, for Ctrl+Shift+T brings back a window.
fn edits(keys: &[String]) -> bool {
    const MOVES: [&str; 14] =
        ["left", "right", "up", "down", "home", "end", "prior", "next", "pageup", "pagedown", "page_up", "page_down", "backspace", "delete"];
    let Some((key, held)) = keys.split_last() else { return false };
    let (key, shift) = (key.as_str(), held.iter().any(|k| k == "shift"));
    held.iter().all(|k| ["ctrl", "control", "shift"].contains(&k.as_str()))
        && held.iter().any(|k| k != "shift")
        && (MOVES.contains(&key) || ["v", "z"].contains(&key) || !shift && ["a", "c", "f", "l", "x", "y"].contains(&key))
}

/// Pointing and scrolling leave the keyboard where it was.
async fn still_kept(shared: &Arc<Mutex<SharedState>>, before: Option<Kept>, began: Option<&Pinned>) -> Option<Kept> {
    let window = match (before, began) {
        (Some(before), _) => before.window,
        (None, Some(began)) => began.clone(),
        (None, None) => focused_window(&shared.lock().await.wm_state).map(Pinned::at)?,
    };
    Some(Kept::at(&window, false))
}

/// Runs the steps in order and stops at the first failure. `began` is the window in front when they were asked
/// for, if that was before now: the first step is for it unless it names another place.
pub async fn run_steps(
    shared: &Arc<Mutex<SharedState>>,
    raw: &[Value],
    reason: Option<String>,
    space: Option<&str>,
    actor: Actor,
    began: Option<Pinned>,
) -> Report {
    // Under the generation it starts with (or its turn's): a stop from now on refuses its input.
    let turn = { shared.lock().await.turns };
    let time = times::part(shared, Part::Hands).await;
    let report = as_task(shared, Box::pin(steps_now(shared, raw, reason, space, actor, began))).await;
    drop(time);
    let mut st = shared.lock().await;
    st.was_told(report.error.as_deref());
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
    mut began: Option<Pinned>,
) -> Report {
    let asked = Instant::now();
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

    let sent_before = shared.lock().await.sent();
    wait_for_the_user(shared, &steps[0], space, halted_before).await;
    // A key is for the window that has the keyboard again once the menu is gone.
    let wm = if names_no_place(&steps[0]) && !is_escape(&steps[0]) { wm_after_escape(shared).await } else { fresh_wm(shared).await };
    let mut before = scene_for_lookup(shared, &wm).await;
    if shared.lock().await.guard(actor).stopped_by_a_menu() && before.menu_open() {
        // The last word before the request ends: the list may be from before the menu closed.
        before = Box::pin(scene_now(shared)).await;
    }
    let mut intent = Vec::with_capacity(steps.len());
    for step in &steps {
        intent.push(describe(shared, step).await);
    }
    {
        let mut st = shared.lock().await;
        if !before.menu_open() && st.wm_state.popup_window.as_ref().is_none_or(Option::is_none) {
            // The menus of Chrome too, which lume-comp does not tell of.
            st.guard(actor).menu_is_gone();
        }
        let closes_menu = matches!(&steps[..], [step] if is_escape(step)) && (before.menu_open() || st.menu_seen().is_some());
        if let Err(err) = st.guard(actor).admit_with(&intent, before.signature(), closes_menu) {
            trace::emit("guard.refused", json!({ "intent": intent, "error": err }));
            return Report { scene: Some(before), ..Report::fail(err) };
        }
    }

    let mut report = Report::default();
    let mut hand = Hand::default();
    // Who thinks between looking and acting may find another window in front. Pointing at a place, or scrolling there,
    // leaves the keyboard where it was, so the step after it is for the window that was seen as well.
    let gives_the_keyboard = |step: &&Step| matches!(step, Step::Click { .. }) || matches!(step, Step::Type { at, .. } if !at.is_empty());
    if began.is_none() && steps.iter().take_while(|step| !gives_the_keyboard(step)).any(names_no_place) {
        let mut st = shared.lock().await;
        // The windows of the screen that goes with the answer.
        let front = focused_window(&wm).map(Pinned::at);
        // With a menu of GTK or Qt open no window is in front, and Escape is what closes it.
        let menu = st.menu_seen().filter(|_| front.is_none() && steps.first().is_some_and(is_escape)).map(|w| Pinned::anywhere(&w.id));
        if menu.is_some() {
            began = menu;
        } else if front.is_none() || front.as_ref().is_some_and(|w| Some(&w.id) != st.looked.as_ref()) {
            // It gets the screen of now with the answer.
            let seen = st.last_seen().map(String::from);
            let why = if front.is_none() { held_by_a_menu(&mut st, seen.as_deref()) } else { None };
            let why = why.filter(|why| *why != FRONT_CHANGED).unwrap_or(LOOK_AGAIN);
            st.shows(Some(before.window_id.clone()));
            // Turned down is a try as well: a model that asks for the same for ever has an end here too.
            let (looks, menu) = (st.looks, st.wm_state.popup_window.as_ref().is_some_and(Option::is_some));
            st.guard(actor).turn_down(looks, menu, asked);
            drop(st);
            trace::emit("step.held", json!({ "intent": intent, "error": why }));
            return Report { scene: Some(before), ..Report::fail(why) };
        } else {
            began = front;
        }
    }
    let mut now = Arc::clone(&before);
    let mut expect = Expect::Little;
    let mut in_menu = false;
    // What a click before may have opened, and whether a menu was open already. Kept until a point of the picture
    // comes, for a key may come between the two.
    let mut may_open = (Opens::Nothing, false);
    // The last click was of the right button, and nobody looked since.
    let mut right = false;
    let mut left_menu = false;
    // The menu that the picture shows is gone, and its points are on the window underneath.
    let mut menu_gone = false;
    // What the window said before the last step, when that only points at something.
    let mut tips: Option<Option<WordsShown>> = None;
    for (i, step) in steps.iter().enumerate() {
        // The user talked: what they say now decides the next step.
        // The first step too: a stop can come while the screen is read.
        if shared.lock().await.halt.load(Ordering::Acquire) != halted_before {
            report.error = Some("stopped before this step: the user took the controls back".into());
            trace::emit("action.halted", json!({ "done": report.done.len(), "left": steps.len() - i }));
            break;
        }
        let front_before = {
            let st = shared.lock().await;
            hand.sent = st.sent();
            focused_window(&st.wm_state).map(|w| w.id.clone())
        };
        hand.saw = Saw::default();
        hand.entered = None;
        // Without a menu nothing is looked at here, and nothing is any slower.
        if std::mem::take(&mut left_menu) || writes(step) && matches!(may_open.0, Opens::Menu | Opens::Submenu) && !right {
            let had = now.menu_open();
            now = Box::pin(settle(shared, &now, expect, Awaits::Nothing)).await;
            menu_gone |= had && !now.menu_open();
            (may_open, right) = ((Opens::Nothing, false), false);
        } else if i == 0 && now.menu_open() && writes(step) {
            // It may have closed since it was read.
            now = Box::pin(scene_now(shared)).await;
            menu_gone |= !now.menu_open();
        }
        if menu_gone && goes_by_picture(step, space) {
            report.fates.push(Fate::Nothing);
            report.saw.push(Saw::default());
            report.error = Some(PICTURE_OLD.into());
            break;
        }
        hand.in_front_of_menu = now.menu_open() && front_before.as_ref() == Some(&now.window_id);
        if writes(step) && (hand.in_front_of_menu || right) {
            report.fates.push(Fate::Nothing);
            report.saw.push(Saw::default());
            report.error = Some(MENU_OPEN.into());
            break;
        }
        hand.enters = matches!(step, Step::Type { submit: true, .. }) || !neg(117) && steps.get(i + 1).is_some_and(is_enter);
        // A tip is no control: only the texts of the window tell of it.
        let points = matches!(step, Step::Hover { .. }) && i + 1 == steps.len() && actor == Actor::Voice;
        let words = if points { shown_now(shared).await } else { None };
        if points {
            tips = Some(words);
        }
        let ran = Box::pin(run_step(shared, step, reason.as_deref(), space, actor, &mut hand, began.take())).await;
        match ran {
            Ok(line) => {
                report.fates.push(match step {
                    // The page takes a moment to answer a press: that is looked at below.
                    Step::Click { .. } | Step::Keys { .. } | Step::Type { submit: true, .. } => Fate::Ran,
                    Step::Hover { .. } => Fate::Seen,
                    Step::Scroll { .. } => proof::fate_of_scroll(&line),
                    Step::Type { .. } => if hand.saw.read { Fate::Seen } else { Fate::Ran },
                });
                report.done.push(line);
            }
            Err(err) => {
                let err = if err == REPEATED && !report.done.is_empty() { REPEATED_LATER.into() } else { err };
                // Nothing is missing but Enter: the text has gone, whole.
                let typed = matches!(step, Step::Type { text, .. } if only_enter_is_missing(&err, text));
                hand.saw.typed = typed;
                let sent = !typed && shared.lock().await.sent() != hand.sent;
                // The windows are not the ones it saw: another look is all it takes.
                let another_look = !sent && err == FRONT_CHANGED;
                report.fates.push(if another_look { Fate::Nothing } else { proof::fate_of_failure(&err, sent) });
                report.saw.push(std::mem::take(&mut hand.saw));
                report.error = Some(err);
                break;
            }
        }
        report.saw.push(std::mem::take(&mut hand.saw));
        expect = expectation(step, hand.last_click.as_ref());
        in_menu |= matches!(step, Step::Click { .. }) && hand.last_click.as_ref().is_some_and(|aimed| aimed.in_menu);
        left_menu = is_escape(step) && (right || now.menu_open() || may_open.0 != Opens::Nothing);
        if let Step::Click { button, .. } = step {
            right = *button == DiveMouseButton::Right;
        }
        // The picture that the next point is of does not show the menu that this click opened.
        let next_by_picture = steps.get(i + 1).is_some_and(|next| goes_by_picture(next, space));
        // A submenu may open inside of the same menu: no window comes, and the keyboard stays where it was. So a click
        // in a menu is looked at without waiting for any news.
        let this = may_open_a_menu(step, hand.last_click.as_ref(), &now);
        if this != Opens::Nothing {
            may_open = (this, now.menu_open());
        }
        let (opens, had_menu) = if next_by_picture { std::mem::replace(&mut may_open, (Opens::Nothing, false)) } else { (Opens::Nothing, false) };
        if opens != Opens::Nothing {
            let shown = if opens == Opens::Unknown {
                // No list to look at, and a menu of most apps takes the keyboard from the window.
                let by = Instant::now() + MENU_WITHIN;
                while focused_window(&fresh_wm(shared).await).is_some() && Instant::now() < by {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Arc::clone(&now)
            } else {
                settle(shared, &now, expect, Awaits::Nothing).await
            };
            let front = { focused_window(&shared.lock().await.wm_state).is_some() };
            if shown.menu_open() && (opens == Opens::Submenu || !had_menu) || !front {
                // Nothing of the next one went out.
                report.fates.push(Fate::Nothing);
                report.saw.push(Saw::default());
                report.error = Some(MENU_OPENED.into());
                break;
            }
            now = shown;
            right = false;
        } else if next_by_picture && matches!(step, Step::Click { .. }) {
            // What lume-comp said by now costs no wait: the keyboard is where it was, or where the click went.
            let front = { focused_window(&shared.lock().await.wm_state).map(|w| w.id.clone()) };
            let clicked = hand.last_click.as_ref().map(|aimed| aimed.window.id.clone());
            if front.is_none() || front != front_before && front != clicked {
                report.fates.push(Fate::Nothing);
                report.saw.push(Saw::default());
                report.error = Some(if front.is_none() { MENU_OPENED } else { PICTURE_OLD }.into());
                break;
            }
        }
        // The next target may be on the page that this click opens.
        if changes_page(step) && steps.get(i + 1).is_some_and(looks_for_something) {
            // Its target would be looked for on a page that is about to leave.
            now = settle(shared, &now, expect, Awaits::Nothing).await;
        }
    }
    let cache = { shared.lock().await.screen_cache.clone() };
    cache.invalidate().await;

    let entered = hand.entered.take().filter(|_| report.ok());
    let tips = tips.filter(|_| report.ok());
    if tips.is_some() {
        // A tip takes a moment to come.
        expect = Expect::Tip;
    }
    let awaits = match (&entered, &tips) {
        (Some(entered), _) => Awaits::Empty(entered),
        (None, Some(Some(words))) => Awaits::Tip(words),
        _ => Awaits::Nothing,
    };
    known_front(shared).await;
    let mut after = settle(shared, &now, expect, awaits).await;
    if shared.lock().await.doubts_the_front().is_some() {
        // It came to the front while the screen was read.
        known_front(shared).await;
        after = settle(shared, &now, Expect::Little, Awaits::Nothing).await;
    }
    trace::emit("scene.built", scene_event(&after, "after_action"));
    let mut changed = after.change_since(&before);
    report.in_menu = in_menu;
    // The menu closes for a click beside it too.
    report.unseen = in_menu && only_the_menu(&before, &after, &hand.known);
    if report.unseen {
        changed = "it was in a menu, and nothing shows that the entry was chosen: look before saying that it is done".into();
    }
    if expect == Expect::Page && report.ok() && after.content() == before.content() {
        changed = "NOTHING happened after Enter, so the search or form was probably not sent".into();
    }
    let mut given = Given::No;
    if let Some(entered) = &entered {
        given = entered.given(shared, &now, &after).await;
        // That is of the Enter, and not of a menu before it.
        report.unseen &= given == Given::No;
        changed = match given {
            Given::Sent => proof::GIVEN.into(),
            Given::Told => proof::GIVEN_AND_TOLD.into(),
            Given::No => changed,
        };
    }
    if let Some(words) = tips {
        let new = match &words {
            Some(words) => new_words(shared, &after, words).await,
            None => None,
        };
        // What could not be read is not told as nothing.
        let idle = new == Some(false) && proof::fate_of_change(&after.change_since(&now)) != Fate::Seen;
        if let Some(saw) = report.saw.last_mut() {
            saw.idle = idle;
        }
    }
    // Only the last press can be told by what the screen shows now.
    let presses = |step: &Step| matches!(step, Step::Click { .. } | Step::Keys { .. } | Step::Type { submit: true, .. });
    if let Some(last) = steps[..report.done.len()].iter().rposition(presses) {
        // A request that ended meanwhile shows what the user did, and not the press.
        let ended = shared.lock().await.halt.load(Ordering::Acquire) != halted_before;
        report.fates[last] = if ended { Fate::Ran } else { proof::fate_of_change(&changed) };
    }
    // The next page of an assistant: in the same window, also under the same title, or in one of its own.
    let moved_on = if after.window_id == before.window_id {
        changed.starts_with("the page changed") || crate::scene::is_next_page(&before.parts(), &after.parts())
    } else {
        !neg(164) && !before.window_id.is_empty() && !after.window_id.is_empty()
    };
    let opens = |(step, saw): (&Step, &Saw)| {
        matches!(step, Step::Click { button: DiveMouseButton::Left, count: 1, .. }) && saw.aim.as_ref().is_some_and(|aim| (aim.presses() == Presses::Opens || neg(95) && aim.presses() == Presses::Leaves || neg(94) && aim.presses() == Presses::Adds))
    };
    let only_opens = report.saw.len() == steps.len() && steps.iter().zip(&report.saw).all(opens);
    trace::emit("action.effect", json!({ "intent": intent, "changed": changed, "title": after.title }));
    let mut st = shared.lock().await;
    st.shows(Some(after.window_id.clone()));
    if !after.menu_open() {
        st.menu_came = None;
    } else if !before.menu_open() {
        st.menu_came = Some(Instant::now());
    }
    st.given = entered.filter(|_| given == Given::Sent && actor == Actor::Voice).map(|entered| GivenAway { entered, before: now });
    if actor == Actor::Voice {
        st.before_action = Some((before, Instant::now()));
    }
    if report.error.as_deref() == Some(POINTER_ELSEWHERE) {
        st.guard(actor).missed += 1;
    } else if report.ok() && matches!(steps.last(), Some(Step::Click { .. })) && report.fates.last() == Some(&Fate::Seen) {
        // A click that shows on the screen: it gets somewhere.
        st.guard(actor).missed = 0;
    }
    // A step held back for another window in front is no failed try: the same one may be right after a look. But
    // that has an end as well.
    let nothing = st.sent() == sent_before;
    let menu = report.error.as_deref().is_some_and(|err| [MENU_OPEN, MENU_STAYED, MENU_OF_ANOTHER].contains(&err));
    let (looks, met) = (st.looks, st.menu_met.is_some());
    let guard = st.guard(actor);
    if !nothing {
        guard.way_is_free();
    }
    if report.held_back() && report.error.as_deref() == Some(RESIZED) {
        // A window that changes its size is the user's doing, and the plan is right: that gets a little longer.
        guard.resized += 1;
        guard.kept_back();
    } else if report.held_back() || nothing && (menu || guard.escape == Escape::Going) {
        guard.turn_down(looks, menu || met, asked);
    } else if !report.missed_whole() {
        guard.record(LastBatch {
            intent,
            screen: after.signature(),
            moved_on: (only_opens || neg(165)) && moved_on,
            error: report.error.clone(),
        });
    }
    drop(st);
    report.changed = Some(changed);
    report.scene = Some(after);
    report
}

/// Whether nothing but a menu tells `after` from `before`: that it closed is no proof that the entry was chosen.
/// `there` are the windows of before.
pub(crate) fn only_the_menu(before: &Scene, after: &Scene, there: &[(String, u32)]) -> bool {
    if after.window_id.is_empty() {
        // A menu has the keyboard: one is open, that one or the next.
        return true;
    }
    if before.window_id.is_empty() {
        // The menu had the keyboard, and closing gives it back to a window of before.
        return there.iter().any(|(id, _)| *id == after.window_id);
    }
    !after.differs_beside_menus(before)
}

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

/// How long the keyboard may take to go to a menu that a click opened. PROVISIONAL: nobody measured it yet.
const MENU_WITHIN: Duration = Duration::from_millis(120);

/// What a click may open that the picture does not show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opens {
    Nothing,
    Menu,
    /// It was in a menu already.
    Submenu,
    /// The app lists nothing.
    Unknown,
}

/// By what is listed where the click went. Most clicks open none, and cost no look.
fn may_open_a_menu(step: &Step, clicked: Option<&Aimed>, scene: &Scene) -> Opens {
    let (Step::Click { button, .. }, Some(aimed)) = (step, clicked) else { return Opens::Nothing };
    let listed = || match &aimed.element {
        Some(element) => element.may_open_a_menu(),
        None => scene.elements_at(aimed.point.0, aimed.point.1).iter().any(|e| e.may_open_a_menu()),
    };
    match () {
        () if aimed.in_menu => Opens::Submenu,
        () if *button == DiveMouseButton::Right || listed() => Opens::Menu,
        () if scene.elements.is_empty() => Opens::Unknown,
        () => Opens::Nothing,
    }
}

/// Whether a step is for a point of the picture, or a mark on it.
fn goes_by_picture(step: &Step, space: Option<&str>) -> bool {
    match step {
        Step::Click { at, .. } | Step::Hover { at } | Step::Scroll { at, .. } | Step::Type { at, .. } => {
            at.element.is_some_and(|id| id > MARK_BASE)
                || at.element.is_none() && at.text.is_none() && at.point.is_some() && !space.is_some_and(|s| s.trim().eq_ignore_ascii_case("global"))
        }
        Step::Keys { .. } => false,
    }
}

/// Whether the point is one that the model saw. The specialist that looks for a name takes a picture of now.
fn by_the_model(at: &Target) -> bool {
    at.element.is_none_or(|id| id > MARK_BASE) && at.text.is_none()
}

fn is_escape(step: &Step) -> bool {
    matches!(step, Step::Keys { keys } if keys.len() == 1 && ["esc", "escape"].contains(&keys[0].trim().to_lowercase().as_str()))
}

/// Whether a step gives the keyboard something that a menu would take. Escape only closes it.
fn writes(step: &Step) -> bool {
    matches!(step, Step::Keys { .. } | Step::Type { .. }) && !is_escape(step)
}

fn changes_page(step: &Step) -> bool {
    matches!(step, Step::Click { .. } | Step::Type { submit: true, .. })
}

/// Whether something with this name says that it opens another window of the program.
fn opens_a_window(name: &str) -> bool {
    const SAYS: [&str; 6] = ["nova janela", "janela nova", "new window", "new incognito window", "new private window", "janela separada"];
    let name = crate::router::fold_accents(name);
    SAYS.iter().any(|says| name.contains(says))
}

/// Whether a step goes to whatever window is in front.
fn names_no_place(step: &Step) -> bool {
    match step {
        Step::Keys { .. } => true,
        Step::Type { at, .. } | Step::Scroll { at, .. } => at.is_empty(),
        Step::Click { .. } | Step::Hover { .. } => false,
    }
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
                    // Two of one name are two: the price of each product, the address of each form.
                    Some((scene, e)) => match scene.among(e.role, &e.name, e.rect.center()).filter(|(_, all)| *all > 1 && !neg(99)) {
                        Some((which, all)) => format!("{} {:?} {} of {all}", e.role, e.name, which + 1),
                        None => format!("{} {:?}", e.role, e.name),
                    },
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

/// What the window in front says besides its controls.
async fn shown_now(shared: &Arc<Mutex<SharedState>>) -> Option<WordsShown> {
    let wm = fresh_wm(shared).await;
    let scene = scene_for_lookup(shared, &wm).await;
    #[cfg(test)]
    let scene = tests::screen().unwrap_or(scene);
    let client = { shared.lock().await.scene_client.clone() };
    client.words_shown(&scene).await
}

/// Keeps where a step is about to press, and whether this request pressed it already. The model may have decided on
/// another screen, and the user came back to this one meanwhile.
async fn aims_again(shared: &Arc<Mutex<SharedState>>, hand: &mut Hand, at: &Target, right: bool, aimed: &Aimed) -> bool {
    let client = { shared.lock().await.scene_client.clone() };
    let scene = client.latest().await;
    #[cfg(test)]
    let scene = tests::screen().or(scene);
    hand.aims(at, right, aimed, &shared.lock().await.wm_state, scene.as_deref());
    let Some(aim) = &mut hand.saw.aim else { return false };
    // What sends or goes on is another button only at another address, and that is told by pages alone.
    const AT_MOST: Duration = Duration::from_millis(100);
    let adds = aim.presses() == Presses::Adds;
    let in_page = aim.known().is_some() && aimed.element.as_ref().is_none_or(|e| e.page.is_some());
    if let Some(scene) = scene.as_ref().filter(|_| !neg(126) && !adds && in_page && aim.presses() == Presses::Once) {
        aim.about = tokio::time::timeout(AT_MOST, client.about(scene)).await.ok();
    }
    if let Some(scene) = scene.filter(|_| adds) {
        aim.about = Some(client.about(&scene).await);
        if let Some((role, name, area)) = aim.known() {
            aim.among = scene.among(role, name, area.center());
        }
    }
    !neg(62) && shared.lock().await.was_pressed(aim)
}

async fn run_step(
    shared: &Arc<Mutex<SharedState>>,
    step: &Step,
    reason: Option<&str>,
    space: Option<&str>,
    actor: Actor,
    hand: &mut Hand,
    began: Option<Pinned>,
) -> Result<String, String> {
    // The window of the click or the text before, for the keys that come right after it.
    let before = hand.kept.take();
    let before = if names_no_place(step) {
        let_it_come(shared, before.as_ref()).await;
        back_from_a_dialog(shared, hand.opened.as_ref(), before).await
    } else {
        before
    };
    let name_of = |aimed: &Aimed, at: &Target| {
        aimed.element.as_ref().map_or_else(|| at.label(), |e| e.name.clone())
    };
    match step {
        Step::Click { at, button, count } => {
            let mut aimed = resolve(shared, at, space).await?;
            if aims_again(shared, hand, at, *button == DiveMouseButton::Right, &aimed).await {
                return Err(REPEATED.into());
            }
            let name = name_of(&aimed, at);
            if hand.in_front_of_menu {
                // Only a point that was seen may be in it.
                if (!aimed.in_menu || aimed.element.is_some()) && Box::pin(scene_now(shared)).await.menu_open() {
                    return Err(MENU_OPEN.into());
                }
                let st = shared.lock().await;
                if st.menu_came.is_some_and(|came| st.last_capture.is_none_or(|taken| taken.captured_at < came)) && by_the_model(at) {
                    return Err(MENU_OPENED.into());
                }
            }
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), true).await;
            hand.known = windows_now(shared).await;
            shared.lock().await.asks_for_a_window(aimed.element.as_ref().is_some_and(|e| opens_a_window(&e.name)));
            press(shared, &mut aimed, *button, *count).await?;
            hand.kept = Some(Kept { click: Some(aimed.element.clone()), ..Kept::at(&aimed.window, true) });
            hand.last_click = Some(aimed);
            Ok(format!("clicked \"{name}\""))
        }
        Step::Hover { at } => {
            let mut aimed = resolve(shared, at, space).await?;
            let name = name_of(&aimed, at);
            show_cursor(shared, aimed.point, reason.unwrap_or(&name), false).await;
            let (x, y) = aimed.point;
            send_at(shared, DiveInputOp::PointerMoveAbs { x, y }, &mut aimed).await?;
            hand.kept = still_kept(shared, before, began.as_ref()).await;
            Ok(format!("pointed at \"{name}\""))
        }
        Step::Scroll { at, reach, pace } => {
            let ((x, y), window) = if at.is_empty() {
                let front = match (&before, &began) {
                    (Some(before), _) => Some(follow(shared, before, before.opens, false, &hand.known).await?),
                    (None, Some(began)) => Some(began.clone()),
                    (None, None) => focused_window(&fresh_wm(shared).await).map(Pinned::at),
                };
                if let Some(front) = &front {
                    hand.came_to(before.as_ref(), &front.id);
                }
                hand.kept = front.as_ref().map(|front| Kept::at(front, false));
                let (window, [x, y, w, h]) = front.and_then(|w| Some((w.clone(), w.place?))).ok_or("no focused window to scroll")?;
                ((f64::from(x) + f64::from(w) * 0.5, f64::from(y) + f64::from(h) * 0.55), window)
            } else {
                let aimed = resolve(shared, at, space).await?;
                hand.kept = still_kept(shared, before, began.as_ref()).await;
                (aimed.point, aimed.window)
            };
            show_cursor(shared, (x, y), reason.unwrap_or("Scroll"), false).await;
            glide::scroll(shared, (x, y), &window, *reach, *pace).await
        }
        Step::Type { at, text, submit } => {
            if has_lines(text) {
                // In a conversation it would send the text up to there, and in a field too.
                return Err(LINE_BREAK.into());
            }
            // Of a step that says where, the text goes there. Without one, to the window that is in front now.
            let mut own = None;
            if !at.is_empty() {
                let mut aimed = resolve(shared, at, space).await?;
                let pressed = aims_again(shared, hand, at, false, &aimed).await;
                if pressed && !hand.saw.aim.as_ref().is_some_and(|aim| aim.editable) {
                    return Err(REPEATED.into());
                }
                if actor == Actor::Voice && !is_address(text) && in_address_bar(shared, &aimed).await {
                    return Err(ADDRESS_BAR_ONLY.into());
                }
                show_cursor(shared, aimed.point, reason.unwrap_or("Typing"), true).await;
                hand.known = windows_now(shared).await;
                press(shared, &mut aimed, DiveMouseButton::Left, 1).await?;
                // Clicked, and nothing typed yet. In a text field that click changes nothing.
                hand.sent = shared.lock().await.sent();
                hand.saw.clicked = !aimed.element.as_ref().is_some_and(Element::is_editable);
                own = Some(Pinned::anywhere(&aimed.window.id));
                hand.last_click = Some(aimed);
            }
            let enter = DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
            // What the text comes after: its own click, or the step before. Neither leaves it for the window that was
            // in front when it began.
            let after = match &own {
                Some(own) => Some(Kept { click: Some(hand.last_click.as_ref().and_then(|aimed| aimed.element.clone())), ..Kept::at(own, false) }),
                None => before,
            };
            let want = match (&after, began) {
                // A window that it opened will do as well.
                (Some(after), _) if after.opens => None,
                (Some(after), _) => Some(after.window.clone()),
                (None, Some(began)) => Some(Pinned::anywhere(&began.id)),
                (None, None) => Some(Pinned::anywhere(&focused_window(&fresh_wm(shared).await).ok_or(NO_FRONT)?.id)),
            };
            let clicked = after.as_ref().and_then(|after| Some((after.window.clone(), after.click.clone()??)));
            let (window, field) = match clicked.filter(|(_, field)| field.is_editable()) {
                Some((window, field)) => (Some(window), Some(field)),
                None => field_after_click(shared, want.as_ref().map(|w| w.id.as_str())).await,
            };
            if own.is_some() && window.as_ref().map(|w| &w.id) != own.as_ref().map(|w| &w.id) {
                return Err(CLICK_OPENED.into());
            }
            // The click may take a moment to open one.
            let clicked = own.is_some();
            let said = |err: String| if clicked && err == FRONT_CHANGED { CLICK_OPENED.into() } else { err };
            let Some(window) = window else {
                // A menu has the keyboard, or nobody has it: as with a key, the model looks again.
                // Where a click may have opened a window, `want` names none, and a menu of the one it was in is still its own.
                let of = after.as_ref().map(|after| after.window.id.as_str()).or(want.as_ref().map(|w| w.id.as_str()));
                let why = held_by_a_menu(&mut *shared.lock().await, of);
                return Err(why.unwrap_or(if after.is_some() { FRONT_CHANGED } else { NO_FRONT }).into());
            };
            if want.is_some_and(|want| want.id != window.id) {
                return Err(FRONT_CHANGED.into());
            }
            if let Some(after) = &after
                && !is_of_the_click(&shared.lock().await.wm_state, &window.id, &after.window.id, &hand.known)
            {
                return Err(if after.click.is_some() { CLICK_OPENED } else { FRONT_CHANGED }.into());
            }
            hand.came_to(after.as_ref(), &window.id);
            // A key that is a step of its own, as an Enter, is still for this window.
            hand.kept = Some(Kept::at(&window, *submit));
            hand.known = windows_now(shared).await;
            let Some(element) = field else {
                let latest = { shared.lock().await.scene_client.clone() }.latest().await;
                #[cfg(test)]
                let latest = tests::screen().or(latest);
                hand.saw.nowhere = latest.as_ref().is_some_and(|scene| scene.elements.iter().any(is_no_place_for_text));
                type_all(shared, None, text, &window).await.map_err(said)?;
                trace::emit("focus.checked", json!({ "element": null, "focused": false }));
                let typed = Typed {
                    read: false,
                    alone: false,
                    no_tree: latest.is_some_and(|scene| scene.no_tree && scene.window_id == window.id),
                    letters: text.chars().count(),
                };
                enter_after(shared, hand, typed, submit.then_some(enter), &window).await?;
                // Announced as done, this was a search in a list of categories.
                return Ok(format!("{}, but no known text field had the keyboard: check with dive_look", typed_line(*submit)));
            };
            let scene = { shared.lock().await.scene_client.clone() }.latest().await;
            #[cfg(test)]
            let scene = tests::described().or(scene);
            let among = scene.filter(|scene| scene.window_id == window.id).and_then(|scene| scene.among(element.role, &element.name, element.rect.center()));
            hand.saw.typed_in = Some((element.name.clone(), among));
            ensure_focus(shared, &window, &element).await.map_err(said)?;
            // Meanwhile, so that the Enter waits for nothing more.
            let words = async {
                let client = { shared.lock().await.scene_client.clone() };
                let scene = client.latest().await;
                #[cfg(test)]
                let scene = tests::screen().or(scene);
                let scene = scene.filter(|scene| *submit && !element.is_password() && scene.window_id == window.id)?;
                client.words_shown(&scene).await
            };
            // The page may be another one once Enter went out.
            let on = async {
                const AT_MOST: Duration = Duration::from_millis(150);
                let client = { shared.lock().await.scene_client.clone() };
                let scene = client.latest().await;
                #[cfg(test)]
                let scene = tests::described().or(scene);
                let scene = scene.filter(|scene| scene.window_id == window.id)?;
                tokio::time::timeout(AT_MOST, client.about(&scene)).await.ok()
            };
            let (shown, words, on) = tokio::join!(type_into(shared, &window, &element, text, hand.enters), words, on);
            hand.saw.typed_on = on;
            // Nobody asked for an Enter: that it was not pressed is no news.
            let shown = shown.map_err(|err| if *submit { err } else { err.strip_suffix(NOT_PRESSED).map_or_else(|| err.clone(), String::from) }).map_err(said)?;
            hand.saw.read = shown.is_some();
            let (added, replaced) = shown.as_ref().map_or((false, false), |written| (written.added, written.replaced));
            let alone = shown.as_ref().is_some_and(|written| replaces(&element, None, true) || written.replaced || is_alone(&written.shown, text));
            let draft = {
                let mut st = shared.lock().await;
                let old = shown.and_then(|written| written.before).filter(|_| added && actor == Actor::Voice);
                let draft = old.is_some_and(|old| st.leaves_draft(&old, text)) && (*submit || !neg(177));
                st.wrote(text);
                draft
            };
            hand.draft = draft;
            if draft && *submit {
                shared.lock().await.text_is_unsure(true);
                return Err(DRAFT_LEFT.into());
            }
            let typed = Typed { read: hand.saw.read, alone, no_tree: false, letters: text.chars().count() };
            let whole = typed.read && !text.trim().is_empty();
            let (sent, title) = {
                let st = shared.lock().await;
                (st.sent() + 1, st.wm_state.windows.iter().find(|w| w.id == window.id).map(|w| w.title.clone()))
            };
            enter_after(shared, hand, typed, submit.then_some(enter), &window).await?;
            hand.entered = title.filter(|_| *submit && whole).map(|title| Entered {
                field: element,
                text: text.clone(),
                window: window.id.clone(),
                title,
                sent,
                words,
            });
            if draft {
                hand.unsure_text = true;
                shared.lock().await.text_is_unsure(true);
            }
            Ok(typed_line(*submit) + if added && !neg(185) { ADDED } else if replaced && !hand.enters && !neg(186) { REPLACED } else { "" })
        }
        Step::Keys { keys } => {
            let enters = keys.last().is_some_and(|key| ["enter", "return", "kp_enter"].contains(&key.trim().to_lowercase().as_str()));
            if enters && hand.draft {
                return Err(DRAFT_LEFT.into());
            }
            if enters && (hand.unsure_text || shared.lock().await.holds_enter()) {
                return Err(CHECK_BEFORE_ENTER.into());
            }
            let after_text = std::mem::take(&mut hand.typed) && enters;
            let left = |err: String| if after_text { left_written(err) } else { err };
            let window = match (&before, began) {
                // A key right after a click is for what was clicked, and for nothing that came of it.
                (Some(before), _) => follow(shared, before, before.opens && before.click.is_none(), is_escape(step), &hand.known).await.map_err(left)?,
                (None, Some(began)) => began,
                (None, None) => focused_window(&fresh_wm(shared).await).map(Pinned::at).ok_or(NO_FRONT)?,
            };
            let window = Pinned::anywhere(&window.id);
            hand.came_to(before.as_ref(), &window.id);
            hand.known = windows_now(shared).await;
            send(shared, &[DiveInputOp::KeyCombo { keys: keys.clone() }], &window).await.map_err(left)?;
            let comes_by = asks_for_a_window(keys).then(|| Instant::now() + DIALOG_WITHIN);
            hand.kept = Some(Kept { comes_by, ..Kept::at(&window, may_open_a_window(keys)) });
            Ok(format!("pressed {}", keys.join("+")))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        static SCREEN: std::cell::RefCell<Option<Arc<Scene>>> = const { std::cell::RefCell::new(None) };
        /// What happens while the next one is read.
        pub(crate) static WHILE_READING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
        /// How often an app was asked for its menus by [`lists_a_menu`].
        pub(crate) static MENUS_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// The elements that the app was asked to show.
        pub(crate) static TOUCHED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// An app that describes its screen, for a test. It stands for the accessibility bus, which no test has.
    pub(crate) fn describe_screen(screen: Option<Scene>) {
        SCREEN.with(|s| *s.borrow_mut() = screen.map(Arc::new));
    }

    /// The same, for who only looks something up in it.
    pub(crate) fn described() -> Option<Arc<Scene>> {
        SCREEN.with(|s| s.borrow().clone())
    }

    pub(super) fn screen() -> Option<Arc<Scene>> {
        if let Some(then) = WHILE_READING.take() {
            then();
        }
        SCREEN.with(|s| s.borrow().clone())
    }

    /// The same, for who does not read it again.
    pub(super) fn seen() -> Option<Arc<Scene>> {
        SCREEN.with(|s| s.borrow().clone())
    }

    #[test]
    fn a_name_that_says_so_opens_a_window() {
        assert!(["Abrir em nova janela", "Nova janela anônima", "New Window", "Open link in new window"].iter().all(|name| opens_a_window(name)));
        assert!(["Nova aba", "Janela", "Salvar", "New", ""].iter().all(|name| !opens_a_window(name)));
    }

    #[test]
    fn accepts_ids_as_numbers_or_strings() {
        for raw in [json!({"type":"click","element":3042}), json!({"type":"click","element":"3042"})] {
            let Step::Click { at, count, .. } = parse_step(&raw).unwrap() else { panic!() };
            assert_eq!((at.element, count), (Some(3042), 1));
        }
    }

    /// A field that shows `text` bit by bit, and stops after `most` characters.
    async fn watch(text: &str, per_read: usize, most: usize, stops_after: usize) -> (Field, usize, Duration) {
        let patience = Patience { still: Duration::from_millis(60), most: Duration::from_millis(600), between: Duration::from_millis(5), stays: Duration::ZERO };
        let reads = std::cell::Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            let shown = text.chars().take((reads.get() * per_read).min(most)).collect::<String>();
            async move { Some(shown) }
        };
        let began = Instant::now();
        let field = watch_field(&read, &|s: &String| holds_text(s, text, false), &|| reads.get() >= stops_after, &patience, false, "bom dia").await;
        (field, reads.get(), began.elapsed())
    }

    #[tokio::test]
    async fn a_long_text_is_read_when_all_of_it_is_there() {
        let long = "a palavra ".repeat(100);
        // it comes in for longer than a field that stands still is waited for
        let (field, _, took) = watch(&long, 20, usize::MAX, usize::MAX).await;
        assert!(matches!(field, Field::Holds(_)) && took > Duration::from_millis(60), "{took:?}");
        // it stopped in the middle: that is an error
        let (field, _, took) = watch(&long, 20, 400, usize::MAX).await;
        assert!(matches!(field, Field::Differs(shown) if shown.chars().count() == 400), "{took:?}");
        // it grows, and there is no end to it: nobody can say
        let (field, _, took) = watch(&"x".repeat(20_000), 1, usize::MAX, usize::MAX).await;
        assert_eq!(field, Field::Growing);
        assert!(took >= Duration::from_millis(600) && took < Duration::from_millis(900), "{took:?}");
        // reading it takes longer than it may stand still, and it grows all the same
        let reads = std::cell::Cell::new(0);
        let slow = || {
            reads.set(reads.get() + 1);
            let shown = long.chars().take(reads.get() * 250).collect::<String>();
            async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                Some(shown)
            }
        };
        let patience = Patience { still: Duration::from_millis(60), most: Duration::from_secs(5), between: Duration::from_millis(5), stays: Duration::ZERO };
        assert!(matches!(watch_field(&slow, &|s: &String| holds_text(s, &long, false), &|| false, &patience, false, "bom dia").await, Field::Holds(_)));
        // a stop is not kept waiting
        let (field, reads, _) = watch(&long, 1, usize::MAX, 3).await;
        assert_eq!((field, reads), (Field::Stopped, 3));
        assert_eq!(watch_field(&|| async { None }, &|_: &String| false, &|| false, &Patience::of("x"), false, "bom dia").await, Field::Unread);
    }

    #[tokio::test]
    async fn a_field_that_is_slow_to_answer_is_not_one_that_cannot_be_read() {
        let patience = Patience { still: Duration::from_millis(60), most: Duration::from_millis(300), between: Duration::from_millis(5), stays: Duration::ZERO };
        let whole = "a palavra ".repeat(100);
        // it answers, goes silent while it takes the text in, and answers again
        let reads = std::cell::Cell::new(0);
        let lags = || {
            reads.set(reads.get() + 1);
            let shown = match reads.get() { 1 => Some("a".to_string()), 2..=10 => None, _ => Some(whole.clone()) };
            async move { shown }
        };
        assert!(matches!(watch_field(&lags, &|s: &String| *s == whole, &|| false, &patience, false, "bom dia").await, Field::Holds(_)));
        // it could be read before the text, and not after it: nobody knows, and that is no "cannot be read"
        assert_eq!(watch_field(&|| async { None }, &|_: &String| false, &|| false, &patience, true, "bom dia").await, Field::Growing);
        // and no text is waited for longer than half a minute
        assert_eq!(Patience::of(&"x".repeat(1_000_000)).most, Duration::from_secs(30));
    }

    #[test]
    fn a_text_is_alone_when_the_field_shows_nothing_else() {
        assert!(is_alone("oi, tudo bem?", "oi, tudo bem?") && is_alone(" oi\n", "oi") && is_alone("a\n\nb", "a b"));
        for (shown, text) in [("oi, tudo", "tudo"), ("oi.", "."), ("ação ação a", "a"), ("", "oi")] {
            assert!(!is_alone(shown, text), "{shown:?} {text:?}");
        }
    }

    #[test]
    fn enter_follows_a_text_in_sight_or_a_short_one_where_nothing_can_be_read() {
        let blind = Typed { read: false, alone: false, no_tree: true, letters: LONG - 1 };
        let may = |typed| enter_may_follow(typed, true);
        assert!(may(blind) && may(Typed { read: true, alone: false, no_tree: false, letters: 20_000 }));
        assert!(!may(Typed { letters: LONG, ..blind }), "a long one");
        assert!(!may(Typed { no_tree: false, ..blind }), "an app that has a tree and did not answer");
        // the other side of the rule: one line changes it
        assert!(!enter_may_follow(blind, false) && enter_may_follow(Typed { read: true, ..blind }, false));
    }

    #[tokio::test]
    async fn a_stop_cuts_a_pause_and_a_reading_short() {
        let began = Instant::now();
        let stopped = || began.elapsed() > Duration::from_millis(50);
        let patience = Patience { still: Duration::from_secs(9), most: Duration::from_secs(9), between: Duration::from_secs(5), stays: Duration::ZERO };
        // between two readings, and in one that does not come back
        assert_eq!(watch_field(&|| async { Some(String::new()) }, &|_: &String| false, &stopped, &patience, true, "bom dia").await, Field::Stopped);
        assert_eq!(watch_field(&std::future::pending, &|_: &String| false, &stopped, &patience, true, "bom dia").await, Field::Stopped);
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
    }

    #[tokio::test]
    async fn a_short_text_waits_no_longer_than_before() {
        let short = Patience::of("bom dia");
        assert_eq!((short.still, short.most), (TEXT_TIMEOUT, TEXT_TIMEOUT));
        // it is there at once
        let began = Instant::now();
        assert!(matches!(watch_field(&|| async { Some("bom dia".to_string()) }, &|s: &String| s == "bom dia", &|| false, &short, false, "bom dia").await, Field::Holds(_)));
        assert!(began.elapsed() < Duration::from_millis(15));
        // it grows for ever: the limit is the one it had, and what it holds is wrong
        let reads = std::cell::Cell::new(0);
        let grows = || {
            reads.set(reads.get() + 1);
            let shown = "x".repeat(reads.get());
            async move { Some(shown) }
        };
        let began = Instant::now();
        assert!(matches!(watch_field(&grows, &|_: &String| false, &|| false, &short, false, "bom dia").await, Field::Differs(_)));
        assert!(began.elapsed() < TEXT_TIMEOUT + Duration::from_millis(100), "{:?}", began.elapsed());
        // 20 000 characters took up to seven seconds, and no limit goes on for minutes
        let long = Patience::of(&"x".repeat(20_000));
        assert!(long.most > Duration::from_secs(10) && long.most < Duration::from_secs(20) && long.still > TEXT_TIMEOUT);
    }

    #[test]
    fn what_a_page_says_when_it_takes_no_text_is_known() {
        for said in [
            "Algo deu errado.", "Ocorreu um problema", "Aguarde 30 segundos", "Você está enviando mensagens rápido demais", "Você não tem permissão", "Não autorizado",
            "Somente administradores podem enviar mensagens", "Usuário não encontrado", "Mensagem muito longa", "Sem internet", "Too many messages", "Slow down!", "Not allowed",
            "Message is too long", "Something went wrong", "Couldn't send", "Não foi possível enviar", "Sua mensagem não foi enviada: faltou o número do pedido.", "Faça login para continuar",
        ] {
            assert!(may_refuse(said, "bom dia"), "{said}");
        }
        for said in ["encerrou", "vou entrar agora", "tente chegar cedo", "de novo não", "no limite", "Lida às 10:32", "Digitando…", "Hoje", "bom dia"] {
            assert!(!may_refuse(said, "bom dia"), "{said}");
        }
        // the text itself, a piece of it, and a refusal that repeats it
        assert!(!may_refuse("deu erro", "olha, deu erro aí") && !may_refuse("Ana: deu erro, 10:32", "deu erro"));
        assert!(may_refuse("Erro ao enviar: deu erro", "deu erro") && may_refuse("Erro", "deu erro"));
    }

    fn told(said: &str, notice: bool, before: Option<&str>) -> Words {
        Words { before: before.map(String::from), ..crate::scene::tests::says(said, notice) }
    }

    #[test]
    fn a_notice_is_in_the_way_only_when_it_may_be_about_the_text() {
        let stands = |said, before| stands_in_the_way(&told(said, true, before), "bom dia");
        for (said, before) in [
            ("Sem conexão", Some("Sem conexão")), ("Você está offline", Some("Você está offline")), ("Preencha o campo", Some("")), ("Preencha o campo", None), ("Ana está digitando…", None),
            ("Sua mensagem será enviada quando a conexão voltar", None), ("Na fila", None), ("Your message will be sent later", None), ("Erros: 1", Some("Erros: 0")),
        ] {
            assert!(stands(said, before), "{said} {before:?}");
        }
        for (said, before) in [
            ("", Some("Preencha o campo")), ("", Some("Ana está digitando…")), ("0/280", Some("7/280")), ("Cookies obrigatórios", Some("Cookies obrigatórios")), ("offline", Some("offline")),
            ("Mensagem enviada", None),
        ] {
            assert!(!stands(said, before), "{said} {before:?}");
        }
    }

    #[test]
    fn only_proof_takes_an_answer_back() {
        let takes = |said, notice, before| tells_it_was_not_sent(&told(said, notice, before), "bom dia");
        for (said, notice) in [
            ("Falha ao enviar", false), ("Mensagem não enviada. Toque para tentar de novo", false), ("bom dia 10:32 Não foi entregue", false), ("Your message was not delivered", false),
            ("Algo deu errado", true), ("Você está enviando mensagens rápido demais", true), ("Sem conexão", true),
        ] {
            assert!(takes(said, notice, None), "{said}");
        }
        for (said, notice) in [
            ("Ana está digitando…", true), ("Nova mensagem de João", true), ("Nova mensagem de João: deu erro aqui", true), ("espere, deu problema aqui", false), ("deu erro", false),
            ("aguarde", false), ("o boleto não foi enviado pelo banco", false), ("Lida às 10:32", false), ("0/280", true), ("", true), ("bom dia", false),
        ] {
            assert!(!takes(said, notice, None), "{said}");
        }
        assert!(!takes("Erros: 1", true, Some("Erros: 0")) && !takes("Sem conexão", true, Some("Sem conexão")) && takes("Sem conexão", true, Some("Conectado")));
        for name in ["Reenviar", "Tentar novamente", "Retry", "Não enviada"] {
            assert!(offers_to_send_again(name, "bom dia"), "{name}");
        }
        for name in ["Ana: tente de novo amanhã cedo", "Tentar de novo só na semana que vem", "Responder", "Curtir", "erro"] {
            assert!(!offers_to_send_again(name, "bom dia"), "{name}");
        }
        assert!(!offers_to_send_again("tente de novo", "tente de novo"));
    }

    #[test]
    fn what_a_silent_page_has_is_not_said_to_be_gone() {
        let mut scene = Scene::empty(1, None, "");
        assert!(not_found(&scene, "Mensagem").ends_with("is not visible on this window"));
        scene.silent = true;
        assert_eq!((not_found(&scene, "Mensagem").as_str(), proof::fate_of_failure(PAGE_SILENT, false)), (PAGE_SILENT, Fate::Nothing));
    }

    #[test]
    fn a_tab_in_a_text_is_no_key() {
        let step = parse_step(&json!({ "type": "type_text", "text": "arroz\t5 kg" })).unwrap();
        assert!(matches!(step, Step::Type { text, .. } if text == "arroz 5 kg"));
    }

    #[test]
    fn a_text_with_lines_may_have_been_sent_in_part() {
        for err in [not_shown("Mensagem", "café"), CHECK_BEFORE_ENTER.into(), format!("{ENTER_LEFT}: busy")] {
            assert!(only_enter_is_missing(&err, "arroz"), "{err}");
            assert!(!only_enter_is_missing(&err, "arroz\ncafé") && !only_enter_is_missing(&err, "arroz\rcafé"), "{err}");
        }
        assert!(!only_enter_is_missing("\"Mensagem\" did not receive keyboard focus", "arroz"));
    }

    #[tokio::test]
    async fn a_page_busy_with_a_long_text_is_waited_for() {
        // measured on Chromium: 5000 letters, and the field said 8 of them for 5 s. Here fewer, at the same pace
        let text = "x".repeat(1500);
        let field = |ready: u64| {
            let began = Instant::now();
            let text = text.clone();
            move || {
                let shown = if began.elapsed() < Duration::from_millis(ready) { text[..8].to_string() } else { text.clone() };
                async move { Some(shown) }
            }
        };
        let patience = Patience::of(&text);
        assert!(matches!(watch_field(&field(2200), &|s: &String| *s == text, &|| false, &patience, true, "bom dia").await, Field::Holds(_)));
        for letters in [500, 5000, 20_000, 1_000_000] {
            let patience = Patience::of(&"x".repeat(letters));
            assert!(patience.still <= Duration::from_secs(10) && patience.most > patience.still, "{letters}");
        }
    }

    #[test]
    fn an_enter_without_an_answer_is_not_said_to_be_missing() {
        let failed = |went: Went, why: &str| enter_failed(&NotSent { went, ..NotSent::from(why) });
        let unknown = failed(Went::Unknown, "timed out");
        assert!(unknown.contains("not known whether Enter") && !unknown.contains(ENTER_LEFT), "{unknown}");
        assert!(failed(Went::Nothing, FRONT_CHANGED).contains(ENTER_LEFT));
        assert_eq!(failed(Went::Unknown, STOPPED), STOPPED);
    }

    #[test]
    fn a_long_text_is_cut_between_characters() {
        // a family, a flag, a letter with an accent of its own and a line break, across every offset of the cut
        for whole in ["👨\u{200d}👩\u{200d}👧", "🇧🇷", "e\u{301}", "\r\n", "é"] {
            for before in TEXT_BATCH - whole.len()..=TEXT_BATCH {
                let text = format!("{}{whole}{}", "a".repeat(before), "b".repeat(TEXT_BATCH));
                let parts = in_parts(&text);
                assert_eq!(parts.concat(), text);
                assert!(parts.iter().all(|part| part.len() <= TEXT_BATCH), "{whole:?}");
                assert_eq!(parts.iter().filter(|part| part.contains(whole)).count(), 1, "{whole:?} after {before}");
            }
        }
        assert_eq!((in_parts(""), in_parts("oi")), (vec![""], vec!["oi"]));
        let endless = format!("e{}", "\u{301}".repeat(TEXT_BATCH));
        assert_eq!(in_parts(&endless).concat(), endless);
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
            Some(LastBatch { intent: click.clone(), screen: 2, moved_on: false, error: error.map(String::from) })
        };
        guard.last = ran(Some("covered by a dialog"));
        let refusal = guard.admit(&click, 2).unwrap_err();
        assert!(refusal.contains("NOT done") && refusal.contains("covered by a dialog"));
        guard.last = ran(None);
        assert!(guard.admit(&click, 2).unwrap_err().contains("already done"));
        let scroll = vec!["scroll By { dx: 0.0, dy: 600.0 } Normal ".to_string()];
        guard.last = Some(LastBatch { intent: scroll.clone(), screen: 2, moved_on: false, error: None });
        assert!(guard.admit(&scroll, 2).is_ok());
        // "Next page" pressed again after the page really changed is legitimate.
        assert!(guard.admit(&click, 3).is_ok());
        assert!(guard.admit(&["keys Return".to_string()], 2).is_ok());
        // Three pages in a row, each with its own. What sends or buys is not pressed again for that.
        let step = "click Leftx1 Próximo".to_string();
        for moved_on in [true, false] {
            guard.last = Some(LastBatch { intent: vec![step.clone()], screen: 2, moved_on, error: None });
            assert_eq!(guard.admit(&[step.clone()], 2).is_ok(), moved_on);
        }
    }

    #[test] fn neg_109() { NEG.set(109); what_a_button_is_comes_from_its_name_and_a_link_says_more() }
    #[test] fn neg_110() { NEG.set(110); a_text_that_is_gone_is_no_failed_try() }
    #[test] fn neg_111() { NEG.set(111); what_a_button_is_comes_from_its_name_and_a_link_says_more() }
    #[test] fn neg_136() { NEG.set(136); what_a_button_is_comes_from_its_name_and_a_link_says_more() }
    #[test]
    fn a_text_that_is_gone_is_no_failed_try() {
        let step = vec!["type submit=true entry \"Mensagem\"".to_string()];
        let mut guard = TurnGuard::default();
        guard.record(LastBatch { intent: step.clone(), screen: 2, moved_on: false, error: Some(format!("{GONE}is empty now{GONE_WHERE}")) });
        let refusal = guard.admit(&step, 2).unwrap_err();
        assert!(refusal.starts_with("already done") && refusal.contains(GONE_WHERE) && !refusal.contains("tell the user what was done"), "{refusal}");
    }

    #[test]
    fn what_a_button_is_comes_from_its_name_and_a_link_says_more() {
        use Presses::{Adds, Leaves, Once, Opens};
        for (role, name, presses) in [
            ("button", "Próximo", Opens), ("button", "Leia mais", Opens), ("button", "Editar", Opens), ("button", "Fechar", Opens), ("button", "Salvar", Leaves), ("link", "Salvar", Leaves), ("button", "Arquivar", Leaves), ("link", "Archive", Leaves),
            ("button", "Adicionar", Adds), ("link", "Adicionar ao carrinho", Adds), ("link", "Adicionar “Feijão” ao carrinho", Adds), ("button", "Adicionar à cesta", Adds), ("link", "Produtos", Leaves), ("link", "Página 3", Leaves), ("link", "Reenviar convite", Leaves), ("link", "Candidatar-se", Leaves),
            ("link", "Meus pedidos", Leaves), ("link", "Agenda", Leaves), ("link", "Assinatura", Leaves), ("link", "Agende agora", Once), ("button", "Fazer pedido", Once), ("link", "Fazer pedido", Once), ("link", "Realizar pagamento", Once), ("link", "Novo pedido", Once), ("link", "Place order", Once),
            ("button", "Adicionar e pagar", Once), ("button", "Adicionar saldo", Once), ("button", "Add funds", Once), ("menu", "Arquivo", Opens),
            ("button", "Produtos", Once), ("button", "", Once), ("link", "", Once), ("button", "Próximo e pagar", Once), ("link", "Enviar mensagem", Once), ("link", "Curtir", Once),
        ].into_iter().chain(["Enviar", "Pagar", "Confirmar", "Excluir", "OK", "Continuar"].into_iter().flat_map(|name| [("button", name, Once), ("link", name, Once)])) {
            assert_eq!(Presses::of(role, name), presses, "{role} {name}");
        }
    }

    /// On a busy machine one call takes seconds. Many of one answer are one try all the same.
    #[test]
    fn what_the_dive_itself_takes_is_no_other_try() {
        let mut guard = TurnGuard::default();
        let ago = |ms: u64| Instant::now().checked_sub(Duration::from_millis(ms)).unwrap();
        guard.turn_down(0, true, ago(9_000));
        for _ in 0..5 {
            // the one before ended nine seconds ago; this one came in right after, and took all that time
            guard.last_down.as_mut().unwrap().at = ago(9_000);
            guard.turn_down(0, true, ago(8_990));
        }
        assert_eq!((guard.turned_down, guard.stopped_by_a_menu()), (1, false));
        // the model took its time, and then it is another one
        for tries in [2, 3] {
            guard.last_down.as_mut().unwrap().at = ago(9_000);
            guard.turn_down(0, true, ago(7_000));
            assert_eq!(guard.turned_down, tries);
        }
        assert!(guard.stopped_by_a_menu());
        // so it is once it has looked
        guard.turn_down(1, true, Instant::now());
        assert_eq!(guard.turned_down, 4);
    }

    /// Gestor 9: a model that insists without a look, each time in less than that, comes to an end too.
    #[test]
    fn quick_answers_without_a_look_add_up() {
        let mut guard = TurnGuard::default();
        let mut stopped = None;
        for nth in 1..=100 {
            guard.turn_down(0, true, Instant::now());
            if guard.stopped_by_a_menu() {
                stopped = Some(nth);
                break;
            }
            guard.thinks_for(Duration::from_millis(300));
        }
        // four times 300 ms are one more try
        assert_eq!((guard.turned_down, stopped), (3, Some(9)));
    }

    #[test]
    fn guard_gives_up_after_failures_on_different_targets() {
        let mut guard = TurnGuard::default();
        let failed = |i: usize, error: Option<&str>| LastBatch {
            intent: vec![format!("click {i}")],
            screen: 7,
            moved_on: false,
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
    fn the_tries_with_something_else_under_the_pointer_are_counted_for_the_whole_request() {
        let mut guard = TurnGuard::default();
        let click = ["click Enviar".to_string()];
        for screen in 0..MAX_FAILURES as u64 {
            // another step works meanwhile, and the screen is another
            assert!(guard.admit(&["hover".to_string()], 10 + screen).is_ok());
            guard.record(LastBatch { intent: vec!["hover".into()], screen: 10 + screen, moved_on: false, error: None });
            assert!(guard.admit(&click, 7).is_ok(), "the same one, on the same screen");
            guard.missed += 1;
        }
        for screen in [7, 9] {
            assert!(guard.admit(&click, screen).unwrap_err().starts_with("stopped: "));
        }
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
