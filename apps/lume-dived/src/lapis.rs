// SPDX-License-Identifier: GPL-3.0-or-later
//! The hands of a drawing: one simple shape at a time, by the keys and the pointer, in an app that `quadro.rs` knows. Before a stroke the
//! app has to tell that it has the tool: with another one the same stroke would drag away what the user drew. It tells by the panel that
//! the tool opens, and that is a proof only after the panel was closed: so each change of the tool goes by way of none. Nothing waits here for its
//! turn: a stop drops the future of the one shape, and all after it with it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_lines::scene::{Area, Color, Paint, Point, Shape, Size};
use lume_wm::drag::Pace;
use lume_wm::{DiveInputOp, DiveMouseButton};
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::{self, SharedState};
use crate::direct;
use crate::porta::{self, De, Vai};
use crate::quadro::{Board, Names, Paints, Tool, named};
use crate::scene::Scene;
use crate::trace;

/// From a key of a colour to the next one: the page draws what the first one did before it hears the second.
const KEY: Duration = Duration::from_millis(40);
/// The app shows a tool or a colour within this, or it is not chosen.
const SHOWS: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 600 });
/// A page that got many clicks at once takes them one after the other, and a key comes after all of them. As long as its panel is there it is
/// waited for: 20 polygons of 24 corners went out in 1.6 s, and the page was at them for more than 3 (24/12/2026).
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 15 });
/// So much of what went out may wait in the page. It takes one thing after the other, and no stop takes back what is with it already: a stop
/// has 200 ms, and this leaves some of them.
const QUEUE: Duration = Duration::from_millis(150);
/// A page is at one click for about so long, in ms, until it tells better: the worst that was measured (25/12/2026).
const COST: f64 = 14.0;
/// What a stroke counts for, in clicks.
const STROKE: usize = 3;
/// After so many acts the app has to tell that it took them.
const SIGNS: usize = 20;
/// Whether it is asked for that also in the middle of a line that goes corner by corner. Not before it is proven that no corner moves.
const SIGNS_IN_A_LINE: bool = false;
/// A click that asks for a sign goes out again after this.
const AGAIN: Duration = Duration::from_millis(if cfg!(test) { 900 } else { 1800 });
/// What the user reads after «Parei no meio do desenho».
pub(crate) const SILENT: &str = "a página não confirmou o que recebeu, então não sei o que saiu.";
/// Readings that have to say the same when it is by what is not there: one that came in part would say it too.
const TWICE: usize = 2;
/// A shape that two points make: nothing between them, and a frame on each side.
const FORM: Pace = Pace { before: Duration::from_millis(17), after: Duration::from_millis(17), every: Duration::from_millis(12), rests: Duration::from_millis(20), stride: f64::INFINITY };
/// Clicks in one batch. A stop comes between two of them.
const TOGETHER: usize = 4;
/// What is smaller than this on the screen, both ways, is a dot.
const DOT: f64 = 6.0;
/// How far a corner may be from the way that is left without it, in pixels.
const ASIDE: f64 = 1.5;

/// A shape that did not go out as it should.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Missed {
    /// For sure nothing of it was drawn, so it may be tried again at once.
    pub(crate) nothing: bool,
    pub(crate) why: String,
}

/// What went out and the page may not have taken yet, by what it takes for each act.
#[derive(Debug, Clone)]
struct Queue {
    /// Of one act, in ms.
    cost: f64,
    /// When the page is through with all of it.
    until: Instant,
    /// Since the last sign.
    acts: usize,
    /// From a click to its sign on a page that has nothing else to do.
    alone: Option<Duration>,
}

impl Queue {
    fn new() -> Self {
        Self { cost: COST, until: Instant::now(), acts: 0, alone: None }
    }

    fn work(&self, acts: usize) -> Duration {
        Duration::from_secs_f64(self.cost * acts as f64 / 1000.0)
    }

    /// So many acts together stay within [`QUEUE`], and one always goes.
    fn together(&self) -> usize {
        ((QUEUE.as_secs_f64() * 1000.0 / self.cost) as usize).clamp(1, TOGETHER)
    }

    /// When so many more acts have room.
    fn room(&self, acts: usize) -> Instant {
        (self.until + self.work(acts)).checked_sub(QUEUE).unwrap_or(self.until)
    }

    fn adds(&mut self, acts: usize) {
        self.until = self.until.max(Instant::now()) + self.work(acts);
        self.acts += acts;
    }

    /// The page told that it took all.
    fn ends(&mut self) {
        (self.until, self.acts) = (Instant::now(), 0);
    }

    /// The sign took `took`, when the acts before it were to take `left`.
    fn learns(&mut self, left: Duration, took: Duration) {
        // Of a few acts the time tells more about the reading than about them.
        if self.acts >= 2 * TOGETHER {
            let took = took.saturating_sub(self.alone.unwrap_or_default());
            self.cost = (self.cost + (took.as_secs_f64() - left.as_secs_f64()) * 1000.0 / self.acts as f64).clamp(4.0, 150.0);
        }
    }
}

/// Where a stop left something of a drawing in the app: a line that goes corner by corner may be open, or the tools stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Left {
    window: String,
    /// What the window was called then: a browser shows other pages in the same one.
    title: String,
}

impl Left {
    /// The window, when it is in front with the board in it.
    fn is_in_front(&self, wm: &lume_wm::WmState) -> Option<String> {
        let front = daemon::in_front(wm).filter(|front| front.id == self.window)?;
        (front.title == self.title || Board::is_titled(&front.title)).then(|| front.id.clone())
    }
}

/// After a stop: whether a line of the drawing waits for more corners, as the app itself says. The user has to know, for their next click
/// would be one. This only reads, and nothing goes out.
pub(crate) async fn leaves_a_line(shared: &Arc<Mutex<SharedState>>) -> bool {
    /// The page takes what it has of the line first.
    const DRAINS: Duration = Duration::from_millis(2 * QUEUE.as_millis() as u64);
    if shared.lock().await.open_line.is_none() {
        return false;
    }
    tokio::time::sleep(DRAINS).await;
    daemon::refresh_windows(shared).await;
    let (client, wm) = {
        let st = shared.lock().await;
        if st.open_line.as_ref().and_then(|open| open.is_in_front(&st.wm_state)).is_none() {
            return false;
        }
        (st.scene_client.clone(), st.wm_state.clone())
    };
    #[cfg(test)]
    if let Some(words) = tests::PAGE_SAYS.with_borrow(Clone::clone) {
        return Board::has_an_open_line(&words);
    }
    client.page_says(&wm).await.is_some_and(|words| Board::has_an_open_line(&words))
}

/// A stop lets nothing more go out, so a line that was in the middle of its corners stays open in the app. There no key chooses another
/// tool, and what comes next would be one more corner of it. The first act after it, of whatever kind, closes the line before it goes.
/// With the board out of sight, behind another window or another page of the same one, the line waits and the act goes. An `Err` tells that
/// the board is there and its line may be open still: then the act must not go.
///
/// Two ways are left. An act that brings the board to the front by a click on it is a corner of the line, as the board is not in front before.
/// And a line that the model opened by clicks of its own, not by [`Lapis`], is not known here.
pub(crate) async fn closes_what_was_left(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    if shared.lock().await.open_line.is_none() {
        return Ok(());
    }
    let is_fresh = daemon::refresh_windows(shared).await;
    let window = {
        let st = shared.lock().await;
        let Some(open) = &st.open_line else { return Ok(()) };
        let Some(window) = open.is_in_front(&st.wm_state) else { return Ok(()) };
        window
    };
    if !is_fresh {
        return Err(format!("{STAYS_OPEN} (the windows do not answer)"));
    }
    let ops = crate::actions::with_key_names(&[DiveInputOp::KeyCombo { keys: vec!["escape".into()] }]);
    direct::send_to(shared, ops, vec![window], De::Cena).await.map_err(|why| format!("{STAYS_OPEN} ({why})"))?;
    shared.lock().await.open_line = None;
    Ok(())
}

/// A stop also leaves the tools as the drawing needs them: they stay after each shape. The next drawing would take that for the wish of the
/// user, and keep it. So the next request for one puts it back, before the model sees the board: this also takes the tool out of the hand,
/// and what the model does next counts on the tool that it saw or chose. Not over what the user has chosen there or writes: that would be
/// gone, and the request may be for it. Then it waits for the request after that. Whether anything may have gone out.
pub(crate) async fn gives_the_lock_back(shared: &Arc<Mutex<SharedState>>) -> bool {
    let is_there = |st: &SharedState| st.left_locked.as_ref().and_then(|left| left.is_in_front(&st.wm_state)).is_some();
    if !is_there(&*shared.lock().await) {
        return false;
    }
    // In a line that is open no key does anything. Once it is closed, what is chosen is that line and nothing of the user.
    let had_a_line = shared.lock().await.open_line.is_some();
    if closes_what_was_left(shared).await.is_err() {
        return false;
    }
    let scene = crate::actions::refresh_scene(shared, "lapis").await;
    if scene.focused_field().is_some() {
        return had_a_line;
    }
    let Some(mut lapis) = Lapis::sees(shared, scene).await.filter(|lapis| had_a_line || !lapis.board.has_chosen(&lapis.scene)) else { return had_a_line };
    #[cfg(test)]
    if let Some(eyes) = tests::EYES.take() {
        lapis.eyes = eyes;
    }
    // Nobody waits long for this.
    (lapis.locked, lapis.stuck) = (true, true);
    let began = Instant::now();
    let went = lapis.unlocks(shared).await;
    trace::emit("lapis.lock_back", json!({ "ms": began.elapsed().as_millis() as u64, "why": went.as_ref().err().map(|missed| &missed.why) }));
    true
}

/// Begins as all that surely did nothing: see `direto::surely_nothing`.
const STAYS_OPEN: &str = "não foi feito: a line of the drawing before is still open in this app, and the escape that closes it did not go out";

fn before(why: impl Into<String>) -> Missed {
    Missed { nothing: true, why: why.into() }
}

fn after(why: impl Into<String>) -> Missed {
    Missed { nothing: false, why: why.into() }
}

fn no_sign(tool: Tool) -> Missed {
    before(format!("the app does not say that it has the tool {tool:?}"))
}

/// What the app is asked before anything goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sign {
    /// The words of help are those of the line.
    Helps,
    /// The words of help are those of a line that waits for its next corner.
    WaitsForACorner,
    /// The colours of this button are open.
    Open(Names),
    /// This button took the click before.
    Took(Names),
    /// A text is being written.
    Writes,
}

enum Eyes {
    /// The app, by what it says of itself.
    App,
    #[cfg(test)]
    Told(Box<dyn Fn(Sign) -> bool + Send + Sync>),
}

pub(crate) struct Lapis {
    board: &'static Board,
    window: String,
    /// With the panel of [`Tool::Rectangle`].
    scene: Arc<Scene>,
    eyes: Eyes,
    tool: Option<Tool>,
    fill: Option<Color>,
    line: Option<Color>,
    size: Option<Size>,
    /// The key that makes the tools stay went out an odd number of times, so once more leaves it as the user had it.
    locked: bool,
    is_solid: bool,
    /// The app told of the tool after the last thing that went out.
    told: bool,
    /// So many of the last things that went out to the board are shapes of this drawing: no more of them are ever taken back. Whether
    /// they came out there, the hands do not know.
    drew: usize,
    /// The shape that goes out goes corner by corner.
    by_corners: bool,
    /// Lines went out corner by corner since the last sign, and nobody saw yet that they were closed.
    unclosed: bool,
    queue: Queue,
    /// The app did not tell that it took what went out. Nothing more goes on the board.
    stuck: bool,
}

impl Lapis {
    /// The app in front, when `scene` shows one that is known. Nothing goes out to it yet.
    pub(crate) async fn sees(shared: &Arc<Mutex<SharedState>>, scene: Arc<Scene>) -> Option<Self> {
        Self::seen_by(shared, scene, Eyes::App).await
    }

    async fn seen_by(shared: &Arc<Mutex<SharedState>>, scene: Arc<Scene>, eyes: Eyes) -> Option<Self> {
        let board = Board::of(&scene)?;
        let window = daemon::in_front(&shared.lock().await.wm_state).filter(|w| scene.window_id.is_empty() || w.id == scene.window_id)?.id.clone();
        // By its address too: another page may have the title and the tools.
        if !crate::pergunta::is_on_the_board(shared, &window).await {
            return None;
        }
        Some(Self { board, window, scene, eyes, tool: None, fill: None, line: None, size: None, locked: false, is_solid: false, told: false, drew: 0, by_corners: false, unclosed: false, queue: Queue::new(), stuck: false })
    }

    /// Makes the app ready for the first shape. What the user is writing there is closed first.
    pub(crate) async fn ready(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        let began = Instant::now();
        let ready = Box::pin(self.gets_ready(shared)).await;
        trace::emit("lapis.ready", json!({ "ms": began.elapsed().as_millis() as u64, "why": ready.as_ref().err().map(|missed| &missed.why) }));
        ready
    }

    async fn gets_ready(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        self.keys(shared, "escape").await?;
        let was_left = {
            let mut st = shared.lock().await;
            st.open_line.take_if(|open| open.window == self.window);
            st.left_locked.as_ref().is_some_and(|left| left.window == self.window)
        };
        self.tool = None;
        self.takes(shared, Tool::Rectangle).await?;
        if !self.locks(shared).await? {
            // They stayed before, and the key took that off.
            self.turns(shared).await?;
            if was_left {
                // By a drawing that was stopped, and not by the user.
                self.locked = true;
                self.notes_the_lock(shared).await;
            }
            self.tool = None;
            self.takes(shared, Tool::Rectangle).await?;
        }
        for names in self.board.plain {
            self.presses(shared, names).await?;
        }
        self.proves(shared, Tool::Rectangle).await
    }

    async fn turns(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        self.told = false;
        if !self.locked {
            // Before the key: a stop may come right after it.
            self.notes_the_lock(shared).await;
        }
        self.keys(shared, self.board.lock.0).await?;
        self.locked = !self.locked;
        if !self.locked {
            shared.lock().await.left_locked = None;
        }
        Ok(())
    }

    async fn notes_the_lock(&self, shared: &Arc<Mutex<SharedState>>) {
        let left = self.left(shared).await;
        shared.lock().await.left_locked = Some(left);
    }

    async fn left(&self, shared: &Arc<Mutex<SharedState>>) -> Left {
        let title = shared.lock().await.wm_state.windows.iter().find(|w| w.id == self.window).map(|w| w.title.clone()).unwrap_or_default();
        Left { window: self.window.clone(), title }
    }

    /// With a tool in hand, presses the key that makes the tools stay, and tells whether they stay now. No browser tells that. But to take it
    /// off gives the tool up, and with none in hand the key of the colours does nothing. As the page takes the keys one after the other,
    /// colours that open tell that the tool outlived the first key, however slow the page is.
    async fn locks(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<bool, Missed> {
        self.turns(shared).await?;
        let (key, names) = self.board.paints(Paints::Line);
        self.keys(shared, key).await?;
        let by = Instant::now() + SHOWS;
        loop {
            if self.is(shared, Sign::Open(names)).await == Some(true) {
                self.keys(shared, "escape").await?;
                return if self.becomes(shared, Sign::Open(names), false).await { Ok(true) } else { Err(before("the colours did not close")) };
            }
            if self.rests(shared, Duration::ZERO).await {
                return Ok(false);
            }
            if Instant::now() >= by {
                return Err(before("the app does not tell whether the tools stay"));
            }
        }
    }

    /// Leaves the tools as the user had them, and none in hand. Without a proof of the tool nothing goes out: the key could do the reverse.
    async fn unlocks(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        self.tool = None;
        self.takes(shared, Tool::Rectangle).await?;
        self.tool = None;
        if self.locks(shared).await? {
            // The user took it off meanwhile, and the key put it on again.
            self.keys(shared, self.board.lock.0).await?;
        }
        Ok(())
    }

    /// What is free to draw on, in points of the screen.
    pub(crate) async fn area(&self, shared: &Arc<Mutex<SharedState>>) -> Area {
        let window = {
            let st = shared.lock().await;
            let window = st.wm_state.windows.iter().find(|w| w.id == self.window);
            window.map_or((0.0, 0.0, 0.0, 0.0), |w| (f64::from(w.x), f64::from(w.y), f64::from(w.width), f64::from(w.height)))
        };
        let (x, y, w, h) = self.board.free(&self.scene, window);
        Area { x, y, w, h }
    }

    /// Whether the board has nothing on it yet, by the welcome that it shows then.
    pub(crate) fn welcomes(&self, area: &Area) -> bool {
        self.board.welcomes(&self.scene, area)
    }

    /// The height of a letter, in points of the screen.
    pub(crate) fn letter(&self, size: Size) -> f64 {
        self.board.letters[size as usize]
    }

    /// Whether anything of the shape would be seen. A detail that does not fit is left out and counted by who draws the figure; the main
    /// piece of one that does not fit is a figure that is missing.
    pub(crate) fn fits(shape: &Shape, area: &Area) -> bool {
        let ends: Vec<Point> = match shape {
            Shape::Ellipse { at, .. } | Shape::Rectangle { at, .. } => vec![(at.x, at.y), (at.x + at.w, at.y + at.h)],
            Shape::Polygon { points, .. } | Shape::Line { points, .. } => points.clone(),
            Shape::Arrow { from, to, .. } => vec![*from, *to],
            Shape::Text { .. } => return true,
        };
        let ends: Vec<_> = ends.into_iter().map(|point| area.screen(point)).collect();
        let span = |of: fn(&(f64, f64)) -> f64| {
            let (low, high) = ends.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), at| (low.min(at), high.max(at)));
            high - low
        };
        span(|at| at.0).max(span(|at| at.1)) >= DOT
    }

    /// Draws one shape over all that is there. An `Ok` tells that the app had the tool and that all of it went out.
    pub(crate) async fn draw(&mut self, shared: &Arc<Mutex<SharedState>>, shape: &Shape, area: &Area) -> Result<(), Missed> {
        let began = Instant::now();
        let mut ready = None;
        self.by_corners = false;
        self.told = false;
        let mut went = if self.stuck { Err(before(SILENT)) } else { Box::pin(self.draws(shared, shape, area, &mut ready)).await };
        if went.is_ok() && self.queue.acts >= SIGNS && !self.tells(shared, false).await {
            went = Err(after(SILENT));
        }
        self.drew = match &went {
            // Excalidraw writes down every corner by itself (`scheduleCapture` as the pointer leaves one): an undo would take the last
            // corner and leave the rest, open.
            Ok(()) if self.by_corners => 0,
            Ok(()) => self.drew + 1,
            Err(missed) if missed.nothing => self.drew,
            // What the last thing on the board is now, nobody knows.
            Err(_) => 0,
        };
        self.told = false;
        if went.is_err() && Self::fits(shape, area) {
            // What is open or in hand now, only a new way by none can tell.
            self.tool = None;
        }
        let kind = match shape {
            Shape::Ellipse { .. } => "ellipse",
            Shape::Rectangle { .. } => "rectangle",
            Shape::Polygon { .. } => "polygon",
            Shape::Line { .. } => "line",
            Shape::Arrow { .. } => "arrow",
            Shape::Text { .. } => "text",
        };
        let ms = |since: Instant| since.elapsed().as_millis() as u64;
        trace::emit("lapis.drew", json!({ "kind": kind, "ms": ms(began), "ready_ms": ready.map(|at: Instant| at.duration_since(began).as_millis() as u64), "nothing": went.as_ref().err().map(|missed| missed.nothing), "why": went.as_ref().err().map(|missed| &missed.why) }));
        went
    }

    async fn draws(&mut self, shared: &Arc<Mutex<SharedState>>, shape: &Shape, area: &Area, ready: &mut Option<Instant>) -> Result<(), Missed> {
        if !Self::fits(shape, area) {
            return Err(before("the shape is too small to be seen"));
        }
        // One whose corners did not all go out.
        closes_what_was_left(shared).await.map_err(before)?;
        let at = |points: &[Point]| points.iter().map(|point| area.screen(*point)).collect::<Vec<_>>();
        match shape {
            Shape::Ellipse { at: rect, paint } | Shape::Rectangle { at: rect, paint } => {
                let tool = if matches!(shape, Shape::Ellipse { .. }) { Tool::Ellipse } else { Tool::Rectangle };
                let ends = at(&[(rect.x, rect.y), (rect.x + rect.w, rect.y + rect.h)]);
                self.chooses(shared, tool, Some(*paint), paint.line).await?;
                *ready = Some(Instant::now());
                self.strokes(shared, &ends, FORM).await
            }
            Shape::Polygon { points, paint } => {
                let whole = at(points);
                let corners = thin(&whole, self.board.one_place, true).filter(|corners| corners.len() > 2);
                self.chooses(shared, if corners.is_some() { Tool::Line } else { Tool::Pencil }, Some(*paint), paint.line).await?;
                *ready = Some(Instant::now());
                match corners {
                    // The last click is on the first corner, and closes it.
                    Some(corners) => self.clicks(shared, &corners, Some(corners[0])).await,
                    None => self.strokes(shared, &whole.iter().chain(whole.first()).copied().collect::<Vec<_>>(), Pace::SURE).await,
                }
            }
            Shape::Line { points, color, smooth } => {
                let whole = at(points);
                let long = whole.windows(2).map(|two| far(two[0], two[1])).sum::<f64>();
                let corners = thin(&whole, self.board.one_place, false).filter(|_| !smooth && long >= self.board.shortest);
                self.chooses(shared, if corners.is_some() { Tool::Line } else { Tool::Pencil }, None, *color).await?;
                *ready = Some(Instant::now());
                match corners {
                    Some(corners) if corners.len() == 2 => self.strokes(shared, &corners, FORM).await,
                    Some(corners) => self.clicks(shared, &corners, None).await,
                    None => self.strokes(shared, &whole, Pace::SURE).await,
                }
            }
            Shape::Arrow { from, to, color } => {
                let ends = at(&[*from, *to]);
                if far(ends[0], ends[1]) < self.board.shortest {
                    return Err(before("the arrow is too short"));
                }
                self.chooses(shared, Tool::Arrow, None, *color).await?;
                *ready = Some(Instant::now());
                self.strokes(shared, &ends, FORM).await
            }
            Shape::Text { at: middle, text, color, size } => {
                self.chooses(shared, Tool::Text, None, *color).await?;
                if self.size != Some(*size) {
                    self.presses(shared, self.board.sizes[*size as usize]).await?;
                    self.presses(shared, self.board.middle).await?;
                    self.proves(shared, Tool::Text).await?;
                    self.size = Some(*size);
                }
                *ready = Some(Instant::now());
                self.send(shared, vec![click(area.screen(*middle))]).await.map_err(before)?;
                // The letters of a text that has no field are keys, and each of them does something to the board.
                if !self.becomes(shared, Sign::Writes, true).await {
                    return Err(after("no field came for the text"));
                }
                direct::write(shared, text, None, true).await.map_err(after)?;
                self.keys(shared, "escape").await.map_err(|missed| after(missed.why))?;
                if !self.becomes(shared, Sign::Writes, false).await {
                    return Err(after("the text stays open"));
                }
                self.queue.ends();
                Ok(())
            }
        }
    }

    /// Whether the app stopped to tell what it took.
    pub(crate) fn is_stuck(&self) -> bool {
        self.stuck
    }

    /// So many of the last shapes can be taken back, each by one undo.
    pub(crate) fn takes_back(&self) -> usize {
        self.drew
    }

    /// One undo of the app, at most once for each shape that went out. That it went out does not tell that the app took it: when the shape was
    /// lost, this takes away the one before it. So it is only for a shape that is seen on the board.
    pub(crate) async fn undo(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        self.drew = self.drew.checked_sub(1).ok_or_else(|| before("the last thing on the board is no shape of this drawing"))?;
        // What comes back may come back chosen.
        self.tool = None;
        self.keys(shared, "ctrl+z").await
    }

    /// Closes a text that is open, and leaves the app with the tool that harms nothing.
    pub(crate) async fn ends(&mut self, shared: &Arc<Mutex<SharedState>>) {
        if closes_what_was_left(shared).await.is_err() {
            return;
        }
        if self.is(shared, Sign::Writes).await == Some(true) {
            let _ = self.keys(shared, "escape").await;
            if !self.becomes(shared, Sign::Writes, false).await {
                return;
            }
        }
        let left = if self.locked { self.unlocks(shared).await } else { self.lets_go(shared).await };
        if let Err(missed) = left {
            trace::emit("lapis.ends", json!({ "why": missed.why, "locked": self.locked }));
        }
        self.tool = None;
    }

    // ---- what is chosen ----

    async fn chooses(&mut self, shared: &Arc<Mutex<SharedState>>, tool: Tool, paint: Option<Paint>, line: Color) -> Result<(), Missed> {
        let fill = paint.map(|paint| paint.fill).filter(|fill| self.fill != Some(*fill));
        let line = Some(line).filter(|line| self.line != Some(*line));
        // The escape of another tool or of a colour would close a line that is open, and nobody would know of it.
        if self.unclosed && (self.tool != Some(tool) || fill.is_some() || line.is_some()) && !self.tells(shared, false).await {
            return Err(before(SILENT));
        }
        self.takes(shared, tool).await?;
        if fill.is_some() || line.is_some() {
            // A colour is for what is chosen, and neither the shape before nor one of the user must get it.
            self.proves(shared, tool).await?;
            if let Some(fill) = fill {
                self.fill = None;
                self.colors(shared, Paints::Fill, fill).await?;
                if !self.is_solid {
                    if !self.reads(shared, SHOWS, 1, |board, scene| board.has_a_fill(scene)).await {
                        return Err(before("the kinds of fill did not come"));
                    }
                    self.presses(shared, self.board.solid).await?;
                    self.is_solid = true;
                }
                self.fill = Some(fill);
            }
            if let Some(line) = line {
                self.line = None;
                self.colors(shared, Paints::Line, line).await?;
                self.line = Some(line);
            }
            // An escape that came after the colours were closed gave the tool up.
            if !self.board.again.contains(&tool) {
                self.tool = None;
            }
            self.takes(shared, tool).await?;
        }
        self.proves(shared, tool).await
    }

    /// Sends the key of the tool. One that is in hand for sure gets it again, where that does no harm: what the shape before left chosen is let
    /// go. Any other goes by way of none, as nothing but a panel that opens after our key tells whose it is.
    async fn takes(&mut self, shared: &Arc<Mutex<SharedState>>, tool: Tool) -> Result<(), Missed> {
        let key = self.board.tool(tool).0;
        if self.tool == Some(tool) && self.board.again.contains(&tool) {
            self.told = false;
            return self.keys(shared, key).await;
        }
        self.tool = None;
        self.lets_go(shared).await?;
        self.keys(shared, key).await?;
        if !self.holds(shared, tool).await || !self.helps(shared, tool).await {
            return Err(no_sign(tool));
        }
        // The panel went away after our escape and came after our key.
        self.queue.ends();
        (self.tool, self.told) = (Some(tool), true);
        Ok(())
    }

    /// Nothing goes on before the app has told of the tool, with nothing chosen.
    async fn proves(&mut self, shared: &Arc<Mutex<SharedState>>, tool: Tool) -> Result<(), Missed> {
        if !self.told && !self.holds(shared, tool).await {
            self.tool = None;
            return Err(no_sign(tool));
        }
        self.told = true;
        Ok(())
    }

    /// Gives up the tool and what is chosen. One escape closes only what is open, and more of them change nothing.
    async fn lets_go(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        self.told = false;
        let by = Instant::now() + if self.stuck { Duration::ZERO } else { PATIENCE };
        let mut tries = 0;
        // Nobody waits so long for a page that is not there any more.
        while tries < 3 || Instant::now() < by && self.board.is_in(&self.scene) {
            tries += 1;
            self.keys(shared, "escape").await?;
            if self.rests(shared, SHOWS).await {
                return Ok(());
            }
        }
        Err(before("the app does not let go of its tool"))
    }

    /// Whether the page has taken all that went out to it. What it paints comes a little later.
    pub(crate) async fn settles(&mut self, shared: &Arc<Mutex<SharedState>>) -> bool {
        if self.tool.is_some() {
            return self.tells(shared, false).await;
        }
        // A panel that closes after an escape and opens after the key that comes next is a sign as well.
        let mut settled = false;
        for _ in 0..2 {
            settled = settled || !self.stuck && self.takes(shared, Tool::Rectangle).await.is_ok();
        }
        self.stuck |= !settled;
        settled
    }

    /// Asks the app for a sign that it took all that went out. It takes one thing after the other, so what a click on its panel does tells
    /// that nothing before the click is left (none of 442 came too early, 25/12/2026). `in_a_line`: one is open, and that is right.
    async fn tells(&mut self, shared: &Arc<Mutex<SharedState>>, in_a_line: bool) -> bool {
        if self.stuck || self.queue.acts == 0 {
            return !self.stuck;
        }
        let (began, acts) = (Instant::now(), self.queue.acts);
        let form = self.board.plain[0];
        let by_form = !matches!(self.tool, Some(Tool::Pencil | Tool::Text));
        let mut told = if by_form { self.tells_by_form(shared, form).await } else { self.tells_by_colors(shared).await };
        let is_open = told && self.unclosed && !in_a_line && !self.is_closed(shared).await;
        told &= !is_open;
        if told {
            self.queue.ends();
            self.unclosed &= in_a_line;
        }
        self.stuck = !told;
        trace::emit("lapis.tells", json!({ "ms": began.elapsed().as_millis() as u64, "acts": acts, "by_form": by_form, "told": told, "open_line": is_open, "cost": self.queue.cost }));
        told
    }

    /// Whether the last line that went corner by corner is over. When the click that closes it was lost, it waits for more corners.
    async fn is_closed(&mut self, shared: &Arc<Mutex<SharedState>>) -> bool {
        if self.becomes(shared, Sign::Helps, true).await {
            return true;
        }
        // Where the tools do not stay, the line that is over takes its tool with it, and its help. What proves it are the words that are not
        // there: the app counts a line that is open as chosen, so its panel may be the one of a chosen shape as well.
        for _ in 0..TWICE {
            if self.is(shared, Sign::WaitsForACorner).await != Some(false) {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
        self.reads(shared, SHOWS, TWICE, |board, scene| !board.holds(scene, Tool::Line)).await
    }

    /// The button that is down already gets a click, which changes nothing, and has the keyboard after it. The board takes that back with the
    /// next click there: a button that has it still tells that the page is behind.
    async fn tells_by_form(&mut self, shared: &Arc<Mutex<SharedState>>, form: Names) -> bool {
        let Some(at) = named(&self.scene, form).map(|e| e.rect.center()) else { return false };
        if !self.becomes_within(shared, Sign::Took(form), false, PATIENCE).await {
            return false;
        }
        let by = Instant::now() + PATIENCE;
        let mut asked: Option<(Instant, Duration)> = None;
        while Instant::now() < by {
            let left = self.queue.until;
            if self.send(shared, vec![click(at)]).await.is_err() {
                return false;
            }
            let last = Instant::now();
            let (sent, left) = *asked.get_or_insert_with(|| (last, left.saturating_duration_since(last)));
            if self.becomes_within(shared, Sign::Took(form), true, AGAIN).await {
                // A sign as soon as the click went out again: the one before was lost, which says nothing of how long the page takes.
                let is_from_a_loss = last > sent && last.elapsed() <= AGAIN / 4;
                if !is_from_a_loss {
                    self.queue.learns(left, sent.elapsed());
                }
                return true;
            }
        }
        false
    }

    /// The pencil and the text have no such button. The user sees the colours for a moment, so it is only for these.
    async fn tells_by_colors(&mut self, shared: &Arc<Mutex<SharedState>>) -> bool {
        let names = self.board.paints(Paints::Line).1;
        let Some(at) = named(&self.scene, names).map(|e| e.rect.center()) else { return false };
        if self.send(shared, vec![click(at)]).await.is_err() || !self.becomes_within(shared, Sign::Open(names), true, PATIENCE).await {
            return false;
        }
        // Nothing goes on the board while they are open.
        if self.send(shared, vec![click(at)]).await.is_ok() && self.becomes(shared, Sign::Open(names), false).await {
            return true;
        }
        self.keys(shared, "escape").await.is_ok() && self.becomes(shared, Sign::Open(names), false).await
    }

    async fn colors(&mut self, shared: &Arc<Mutex<SharedState>>, paints: Paints, color: Color) -> Result<(), Missed> {
        let (key, names) = self.board.paints(paints);
        self.told = false;
        self.keys(shared, key).await?;
        if !self.becomes(shared, Sign::Open(names), true).await {
            return Err(before("the colours did not open"));
        }
        // They were closed, and opened after our key.
        self.queue.ends();
        for key in self.board.color(color) {
            self.keys(shared, &key).await?;
            tokio::time::sleep(KEY).await;
        }
        self.keys(shared, "escape").await?;
        if !self.becomes(shared, Sign::Open(names), false).await {
            return Err(before("the colours did not close"));
        }
        Ok(())
    }

    /// A button of the panel. Whether it is down no browser tells, but the one that took the click has the keyboard (measured on 24/12/2026).
    /// To press one that is down changes nothing, so one that did not take it gets one more.
    async fn presses(&mut self, shared: &Arc<Mutex<SharedState>>, names: Names) -> Result<(), Missed> {
        self.told = false;
        let at = named(&self.scene, names).map(|e| e.rect.center()).ok_or_else(|| before(format!("{:?} is not in the panel", names[0])))?;
        let is_alone = self.queue.acts == 0 && self.is(shared, Sign::Took(names)).await == Some(false);
        for nth in 0..2 {
            self.send(shared, vec![click(at)]).await.map_err(before)?;
            let sent = Instant::now();
            if self.becomes(shared, Sign::Took(names), true).await {
                if is_alone && nth == 0 {
                    let took = sent.elapsed();
                    self.queue.alone = Some(self.queue.alone.map_or(took, |alone| alone.min(took)));
                    self.queue.ends();
                }
                return Ok(());
            }
        }
        trace::emit("lapis.pressed", json!({ "button": names[0], "took": false }));
        if self.board.sure.contains(&names[0]) { Err(before(format!("{:?} did not take the click", names[0]))) } else { Ok(()) }
    }

    // ---- what the app says ----

    /// Reads the app until so many readings one after the other say it, and keeps the last one. Another window in front never says it.
    async fn reads(&mut self, shared: &Arc<Mutex<SharedState>>, within: Duration, times: usize, is: impl Fn(&Board, &Scene) -> bool) -> bool {
        let by = Instant::now() + within;
        let mut said = 0;
        loop {
            self.scene = crate::actions::refresh_scene(shared, "lapis").await;
            said = if (self.scene.window_id.is_empty() || self.scene.window_id == self.window) && is(self.board, &self.scene) { said + 1 } else { 0 };
            if said >= times {
                return true;
            }
            if said == 0 && Instant::now() >= by {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
    }

    async fn rests(&mut self, shared: &Arc<Mutex<SharedState>>, within: Duration) -> bool {
        self.reads(shared, within, TWICE, Board::rests).await
    }

    async fn holds(&mut self, shared: &Arc<Mutex<SharedState>>, tool: Tool) -> bool {
        self.reads(shared, SHOWS, TWICE, |board, scene| board.holds(scene, tool)).await
    }

    /// The rectangle and the line differ only in the words of help.
    async fn helps(&self, shared: &Arc<Mutex<SharedState>>, tool: Tool) -> bool {
        !matches!(tool, Tool::Rectangle | Tool::Line) || self.becomes(shared, Sign::Helps, tool == Tool::Line).await
    }

    /// `None`: the app does not tell.
    async fn is(&self, shared: &Arc<Mutex<SharedState>>, sign: Sign) -> Option<bool> {
        match &self.eyes {
            Eyes::App => {}
            #[cfg(test)]
            Eyes::Told(tells) => return Some(tells(sign)),
        }
        match sign {
            Sign::Open(names) => {
                let client = shared.lock().await.scene_client.clone();
                client.is_open(named(&self.scene, names)?).await
            }
            Sign::Took(names) => {
                let client = shared.lock().await.scene_client.clone();
                client.is_focused(named(&self.scene, names)?).await
            }
            Sign::Helps | Sign::WaitsForACorner => {
                let (client, wm) = {
                    let st = shared.lock().await;
                    (st.scene_client.clone(), st.wm_state.clone())
                };
                daemon::in_front(&wm).filter(|w| w.id == self.window)?;
                client.page_says(&wm).await.filter(|words| !words.is_empty()).map(|words| if sign == Sign::Helps { self.board.is_help_of_line(&words) } else { self.board.is_help_of_open_line(&words) })
            }
            Sign::Writes => Some(crate::actions::refresh_scene(shared, "lapis").await.focused_field().is_some()),
        }
    }

    async fn becomes(&self, shared: &Arc<Mutex<SharedState>>, sign: Sign, wanted: bool) -> bool {
        self.becomes_within(shared, sign, wanted, SHOWS).await
    }

    async fn becomes_within(&self, shared: &Arc<Mutex<SharedState>>, sign: Sign, wanted: bool, within: Duration) -> bool {
        let by = Instant::now() + within;
        loop {
            if self.is(shared, sign).await == Some(wanted) {
                return true;
            }
            if Instant::now() >= by {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
    }

    // ---- what goes out ----

    /// Until the page has room for so many more acts: see [`QUEUE`].
    async fn waits(&mut self, acts: usize) {
        tokio::time::sleep_until(self.queue.room(acts).into()).await;
        self.queue.adds(acts);
    }

    /// To the window of the drawing and to no other, whatever is in front by now.
    async fn send(&mut self, shared: &Arc<Mutex<SharedState>>, ops: Vec<DiveInputOp>) -> Result<(), String> {
        self.waits(ops.len()).await;
        direct::send_to(shared, ops, vec![self.window.clone()], De::Cena).await.map(drop)
    }

    async fn keys(&mut self, shared: &Arc<Mutex<SharedState>>, keys: &str) -> Result<(), Missed> {
        let keys = keys.split('+').map(String::from).collect();
        self.send(shared, crate::actions::with_key_names(&[DiveInputOp::KeyCombo { keys }])).await.map_err(before)
    }

    async fn strokes(&mut self, shared: &Arc<Mutex<SharedState>>, points: &[(f64, f64)], pace: Pace) -> Result<(), Missed> {
        self.waits(STROKE).await;
        let began = Instant::now();
        let passe = porta::passes(shared, &Vai::Cena { janela: &self.window }).await.map_err(before)?;
        let (went, elsewhere) = daemon::drag_direct(shared, points, None, &self.window, pace, &passe, De::Cena).await;
        trace::emit("input.sent", json!({ "backend": "direct", "ops": [{ "type": "drag", "points": points }], "ms": began.elapsed().as_millis() as u64, "error": went.as_ref().err() }));
        went.map_err(|why| Missed { nothing: elsewhere, why })
    }

    /// One click for each corner, and the last one on `closes`, or a key that ends the line.
    async fn clicks(&mut self, shared: &Arc<Mutex<SharedState>>, corners: &[(f64, f64)], closes: Option<(f64, f64)>) -> Result<(), Missed> {
        (self.by_corners, self.unclosed) = (true, true);
        let left = self.left(shared).await;
        shared.lock().await.open_line = Some(left);
        let all: Vec<DiveInputOp> = corners.iter().chain(closes.iter()).map(|at| click(*at)).collect();
        for (i, some) in all.chunks(self.queue.together()).enumerate() {
            if SIGNS_IN_A_LINE && i > 0 && self.queue.acts >= SIGNS && !self.tells(shared, true).await {
                return Err(after(SILENT));
            }
            self.send(shared, some.to_vec()).await.map_err(|why| if i == 0 { before(why) } else { after(why) })?;
        }
        if closes.is_none() {
            self.keys(shared, "enter").await.map_err(|missed| after(missed.why))?;
        }
        shared.lock().await.open_line = None;
        Ok(())
    }
}

fn click((x, y): (f64, f64)) -> DiveInputOp {
    DiveInputOp::PointerClick { x: Some(x), y: Some(y), button: DiveMouseButton::Left, count: 1 }
}

fn far(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The way without the points that an app takes for the one before. `None` when it is not the same way any more, or when a corner is
/// so near the first one that the app would end the line there.
fn thin(points: &[(f64, f64)], one_place: f64, is_closed: bool) -> Option<Vec<(f64, f64)>> {
    let mut left: Vec<(f64, f64)> = Vec::new();
    for point in points {
        if left.last().is_none_or(|last| far(*last, *point) >= one_place) {
            left.push(*point);
        }
    }
    let first = *left.first()?;
    if is_closed {
        // The way back to the first one is the last click.
        while left.len() > 1 && far(left[left.len() - 1], first) < one_place {
            left.pop();
        }
    } else if left.len() > 1 && left.last() != points.last() {
        left.pop();
        left.extend(points.last());
    }
    let ends: Vec<_> = left.iter().copied().zip(left.iter().copied().skip(1).chain(is_closed.then_some(first))).collect();
    let to_way = |p: (f64, f64)| {
        let to_side = |&(a, b): &((f64, f64), (f64, f64))| {
            let size = far(a, b).powi(2);
            let part = if size == 0.0 { 0.0 } else { (((p.0 - a.0) * (b.0 - a.0) + (p.1 - a.1) * (b.1 - a.1)) / size).clamp(0.0, 1.0) };
            far(p, (a.0 + part * (b.0 - a.0), a.1 + part * (b.1 - a.1)))
        };
        ends.iter().map(to_side).fold(f64::INFINITY, f64::min)
    };
    let is_apart = left.windows(2).all(|two| far(two[0], two[1]) >= one_place) && left.iter().skip(1).all(|corner| far(*corner, first) >= one_place);
    (left.len() > 1 && is_apart && points.iter().all(|point| to_way(*point) <= ASIDE)).then_some(left)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex as Shut;

    use lume_dive_lines::scene::{Hue, Rect};
    use serde_json::Value;

    use super::*;
    use crate::actions::tests::{describe_app, describe_screen};

    thread_local! {
        /// The words of the page after a stop.
        pub(crate) static PAGE_SAYS: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
        /// What the hands that only put something back see of the app.
        pub(super) static EYES: std::cell::RefCell<Option<Eyes>> = const { std::cell::RefCell::new(None) };
    }

    /// The middle of a button.
    fn place(i: usize) -> (f64, f64) {
        (120.0, 110.0 + 20.0 * i as f64)
    }

    fn ops(seen: &Shut<Vec<Value>>) -> Vec<Value> {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).collect()
    }

    async fn taken(name: &str) -> (Arc<Mutex<SharedState>>, Arc<Shut<Vec<Value>>>, Lapis) {
        let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-{name}"), "ok");
        let shared = daemon::tests::acting(&sock);
        let mut lapis = Browser::default().opens(&shared, &seen).await;
        assert!(ops(&seen).is_empty(), "to know the app takes no input");
        daemon::as_task(&shared, lapis.ready(&shared)).await.unwrap();
        (shared, seen, lapis)
    }

    /// How the browser of a test is not the best one.
    #[derive(Default, Clone)]
    struct Browser {
        /// The user made the tools stay.
        locked: bool,
        /// The user has a shape chosen.
        chosen: bool,
        /// This many corners of a line are there already.
        corners: usize,
        /// Its tree tells what was there at the reading before.
        lags: bool,
        /// It takes one input after the other, and is at each of them for so long. Without it: all of them at once.
        page: Option<Arc<Page>>,
        /// A press of this key never comes to the page: after so many inputs, and after so many more of the same key. `click`: on the
        /// panel, and `corner`: on the board.
        loses: Arc<Shut<Option<(&'static str, usize, usize)>>>,
    }

    struct Page {
        each: Shut<Duration>,
        /// When it is through with each input, and how long the last one had to wait for its turn, with all before it.
        done: Shut<Vec<(Instant, Duration)>>,
    }

    impl Page {
        fn done(&self) -> usize {
            let now = Instant::now();
            self.done.lock().unwrap().iter().filter(|(at, _)| *at <= now).count()
        }

        /// The longest that an input had to wait, of those from `from` on.
        fn waited(&self, from: usize) -> Duration {
            self.done.lock().unwrap().iter().skip(from).map(|(_, waited)| *waited).max().unwrap_or_default()
        }

        /// How long it is still at what it has.
        fn left(&self) -> Duration {
            self.done.lock().unwrap().last().map(|(at, _)| at.saturating_duration_since(Instant::now())).unwrap_or_default()
        }
    }

    impl Browser {
        /// One that is at each input for `ms`, from the first one that goes out.
        fn slow(ms: u64, seen: &Arc<Shut<Vec<Value>>>) -> Self {
            let page = Arc::new(Page { each: Shut::new(Duration::from_millis(ms)), done: Shut::default() });
            let (all, its) = (Arc::downgrade(seen), Arc::downgrade(&page));
            std::thread::spawn(move || {
                while let (Some(seen), Some(page)) = (all.upgrade(), its.upgrade()) {
                    // A page takes all moves of the pointer that wait as one.
                    let is_move: Vec<bool> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().into_iter().flatten()).map(|op| op["type"] == "pointer_move_abs").collect();
                    let (now, each) = (Instant::now(), *page.each.lock().unwrap());
                    let mut done = page.done.lock().unwrap();
                    for is_move in is_move.into_iter().skip(done.len()).collect::<Vec<_>>() {
                        let at = done.last().map_or(now, |(at, _)| now.max(*at)) + if is_move { Duration::ZERO } else { each };
                        done.push((at, at - now));
                    }
                    drop(done);
                    drop((seen, page));
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            Self { page: Some(page), ..Self::default() }
        }

        fn until(&self) -> usize {
            self.page.as_ref().map_or(usize::MAX, |page| page.done())
        }

        async fn opens(&self, shared: &Arc<Mutex<SharedState>>, seen: &Arc<Shut<Vec<Value>>>) -> Lapis {
            let (shown, how, before) = (Arc::clone(seen), self.clone(), std::cell::Cell::new(0));
            describe_app(move || {
                let last = before.replace(ops(&shown).len());
                Light::after(&shown, &how, if how.lags { last } else { how.until() }).scene()
            });
            let (told, how) = (Arc::clone(seen), self.clone());
            daemon::as_task(shared, async {
                let scene = crate::actions::refresh_scene(shared, "test").await;
                Lapis::seen_by(shared, scene, Eyes::Told(Box::new(move |sign| Light::after(&told, &how, how.until()).tells(sign)))).await.expect("it is known")
            })
            .await
        }

        fn now(&self, seen: &Shut<Vec<Value>>) -> Light {
            Light::after(seen, self, usize::MAX)
        }

        fn will_lose(&self, key: &'static str, after: usize, seen: &Shut<Vec<Value>>) {
            *self.loses.lock().unwrap() = Some((key, ops(seen).len(), after));
        }
    }

    /// Excalidraw in a browser that was opened with `--force-renderer-accessibility=basic`, which is what the Dive asks for: that mode
    /// never tells of a button that it is pressed or checked (`AXObject::Serialize` goes back before `SetCheckedState`). What it does tell
    /// is what is there, what is open and what has the keyboard. The names for each tool are as Chromium 159 told them on 24/12/2026 with an
    /// empty board. What a key does is from the source of the app.
    #[derive(Default)]
    struct Light {
        tool: String,
        locked: bool,
        open: Option<&'static str>,
        writes: bool,
        /// Of a line that goes corner by corner.
        corners: Vec<(f64, f64)>,
        /// The shape that was drawn last is chosen.
        selects: bool,
        is_filled: bool,
        /// The tool of each shape that came out.
        drew: Vec<String>,
        /// The buttons of the panel that were pressed.
        pressed: Vec<String>,
        /// The last one of them, until something else takes the keyboard.
        focus: Option<String>,
        /// A colour came while a shape was chosen, and that shape got it.
        repainted: bool,
        /// The key of the arrow came while it was in hand.
        is_other_arrow: bool,
    }

    impl Light {
        /// A click this close to the first corner closes the line.
        const CLOSES: f64 = 8.0;
        /// What is left of the board are the bar and the panel.
        const LEFT: f64 = 250.0;

        /// What it is once it got the first `until` inputs.
        fn after(seen: &Shut<Vec<Value>>, how: &Browser, until: usize) -> Self {
            let corners: Vec<_> = (0..how.corners).map(|n| (300.0 + 90.0 * n as f64, 200.0)).collect();
            let mut app = Self { tool: if how.corners > 0 { "l" } else { "v" }.into(), locked: how.locked, selects: how.chosen, corners, ..Self::default() };
            let mut loses = *how.loses.lock().unwrap();
            let mut is_lost = |what: &str, n: usize| {
                let Some((lost, from, after)) = loses.filter(|(lost, from, _)| *lost == what && n >= *from) else { return false };
                loses = after.checked_sub(1).map(|after| (lost, from, after));
                loses.is_none()
            };
            for (n, op) in ops(seen).into_iter().enumerate().take(until) {
                match op["type"].as_str().unwrap() {
                    "key_combo" => {
                        let keys: Vec<String> = op["keys"].as_array().unwrap().iter().map(|key| key.as_str().unwrap().to_lowercase()).collect();
                        let key = keys.join("+");
                        if !is_lost(&key, n) {
                            app.key(&key);
                        }
                    }
                    "pointer_click" if op["x"].as_f64().unwrap() > Self::LEFT => {
                        app.focus = None;
                        if !is_lost("corner", n) {
                            app.click((op["x"].as_f64().unwrap(), op["y"].as_f64().unwrap()));
                        }
                    }
                    "pointer_click" if !is_lost("click", n) => {
                        let y = op["y"].as_f64().unwrap();
                        app.focus = app.scene().elements.iter().find(|e| (e.rect.center().1 - y).abs() < 1.0).map(|e| e.name.clone());
                        app.pressed.extend(app.focus.clone());
                        if app.focus.as_deref() == Some("Stroke") {
                            app.open = if app.open == Some("Stroke") { None } else { Some("Stroke") };
                        }
                    }
                    "pointer_button" if op["pressed"] == false => {
                        app.focus = None;
                        app.comes_out();
                    }
                    _ => {}
                }
            }
            app
        }

        fn key(&mut self, key: &str) {
            match key {
                "escape" if self.open.is_some() => self.open = None,
                "escape" if self.writes => {
                    self.writes = false;
                    self.comes_out();
                }
                "escape" | "enter" | "return" if !self.corners.is_empty() => {
                    self.corners.clear();
                    self.comes_out();
                }
                // With nothing begun it gives up the tool, also one that is locked, and what is chosen (`actionDeselect`).
                "escape" => (self.tool, self.selects) = ("v".into(), false),
                // Letters of a text, and those that choose a colour.
                _ if self.writes => {}
                _ if self.open.is_some() => {
                    self.is_filled |= self.open == Some("Background");
                    self.repainted |= self.selects;
                }
                "g" if self.has_a_background() => self.open = Some("Background"),
                "s" if self.has_a_panel() => self.open = Some("Stroke"),
                // To take the lock off chooses the tool that selects (`toggleLock`).
                "q" => {
                    if self.locked {
                        self.tool = "v".into();
                    }
                    self.locked = !self.locked;
                }
                // In a line that is open no key chooses a tool.
                // This one keeps what is chosen (`setActiveTool`).
                "v" if self.corners.is_empty() => self.tool = key.into(),
                "r" | "o" | "a" | "l" | "p" | "t" if self.corners.is_empty() => {
                    self.is_other_arrow |= key == "a" && self.tool == "a";
                    (self.tool, self.selects) = (key.into(), false);
                }
                _ => {}
            }
        }

        fn click(&mut self, at: (f64, f64)) {
            match self.tool.as_str() {
                "t" => self.writes = true,
                "l" if self.corners.len() > 2 && far(self.corners[0], at) < Self::CLOSES => {
                    self.corners.clear();
                    self.comes_out();
                }
                "l" => self.corners.push(at),
                _ => {}
            }
        }

        fn comes_out(&mut self) {
            self.drew.push(self.tool.clone());
            // The pencil stays by itself.
            if !self.locked && self.tool != "p" {
                (self.tool, self.selects) = ("v".into(), true);
            }
        }

        fn has_a_panel(&self) -> bool {
            self.tool != "v" || self.selects
        }

        /// Whose panel it is: that of the tool, or of the shape that is chosen.
        fn shown(&self) -> &str {
            self.drew.last().filter(|_| self.selects).unwrap_or(&self.tool)
        }

        fn has_a_background(&self) -> bool {
            ["r", "o", "l", "p"].contains(&self.shown())
        }

        fn scene(&self) -> Scene {
            const EXPANDED: u64 = 1 << 10;
            const FOCUSED: u64 = 1 << 12;
            let mut names = vec!["Keep selected tool active after drawing", "Hand (panning tool)", "Selection", "Rectangle", "Diamond", "Ellipse", "Arrow", "Line", "Draw", "Text", "Sticky note", "Eraser", "More tools", "Zoom: 100%", "Undo", "Redo", "Library", "Help"];
            let has = |tools: &[&str]| tools.contains(&self.shown());
            // `getShapeActionPredicates`. What a selection adds is `Duplicate` and `Delete`.
            for (is, more) in [
                (self.has_a_panel(), &["Stroke"][..]),
                (self.has_a_background(), &["Background"]),
                (self.has_a_background() && self.is_filled, &["Hachure (Alt-Click)", "Cross-hatch", "Solid"]),
                (has(&["r", "o", "a", "l", "p"]), &["Stroke width", "Thin", "Medium", "Bold"]),
                (has(&["p"]), &["Pressure", "Constant", "Variable"]),
                (has(&["r", "o", "a", "l"]), &["Stroke style", "Solid", "Dashed", "Dotted", "Sloppiness", "Architect", "Artist", "Cartoonist"]),
                (has(&["r", "l"]), &["Edges", "Sharp", "Round"]),
                (has(&["a"]), &["Arrow type", "Sharp arrow", "Curved arrow", "Elbow arrow", "arrowhead_start", "arrowhead_end"]),
                (has(&["t"]), &["Show font picker", "Font size", "Small", "Medium", "Large", "Very large", "Text align", "Left", "Center", "Right"]),
                (self.has_a_panel(), &["Opacity 100 0"]),
                (has(&["r", "o", "a", "l", "t"]), &["Send to back — Ctrl+Shift+[", "Send backward — Ctrl+["]),
                (self.selects, &["Duplicate", "Delete"]),
            ] {
                names.extend(is.then_some(more).into_iter().flatten().copied());
            }
            let mut scene = Scene::empty(1, None, "");
            scene.window_id = "1".into();
            scene.title = "Sem título - Excalidraw".into();
            scene.elements = names.iter().enumerate().map(|(i, name)| crate::scene::tests::element(name, place(i).0 - 20.0, place(i).1 - 10.0, false)).collect();
            scene.elements.iter_mut().filter(|e| self.open.is_some_and(|open| open == e.name)).for_each(|e| e.states |= EXPANDED);
            if self.writes {
                let field = crate::scene::tests::element("", 500.0, 300.0, false);
                scene.elements.push(crate::scene::Element { role: "entry", states: FOCUSED, ..field });
            }
            scene
        }

        /// What the hands ask for by itself.
        fn tells(&self, sign: Sign) -> bool {
            match sign {
                Sign::Open(names) => self.open == Some(names[0]),
                Sign::Took(names) => self.focus.as_deref() == Some(names[0]),
                Sign::Helps => self.tool == "l" && self.corners.is_empty(),
                Sign::WaitsForACorner => self.tool == "l" && !self.corners.is_empty(),
                Sign::Writes => self.writes,
            }
        }
    }

    /// No browser of a user tells which button is down.
    #[test]
    fn a_browser_that_never_tells_of_a_pressed_button_is_drawn_in_all_the_same() {
        crate::daemon::tests::stack::stays_within("lapis::a_browser_that_never_tells_of_a_pressed_button_is_drawn_in_all_the_same", a_browser_that_never_tells_of_a_pressed_button_is_drawn_in_all_the_same_now);
    }

    async fn a_browser_that_never_tells_of_a_pressed_button_is_drawn_in_all_the_same_now() {
        let (at, ink, red) = (Rect { x: 400.0, y: 300.0, w: 200.0, h: 150.0 }, Color::new(Hue::Black, 3), Color::new(Hue::Red, 3));
        let ends = || vec![(400.0, 300.0), (600.0, 300.0), (500.0, 420.0)];
        // Without its first `q` the tools do not stay, and nobody can know.
        for (locked, lags, lost) in [(false, false, None), (true, false, None), (false, true, None), (true, true, None), (false, false, Some("q")), (false, true, Some("q"))] {
            let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-light-{locked}-{lags}-{}", lost.is_some()), "ok");
            let shared = daemon::tests::acting(&sock);
            let app = Browser { locked, lags, ..Browser::default() };
            if let Some(key) = lost {
                app.will_lose(key, 0, &seen);
            }
            let case = format!("locked: {locked}, lags: {lags}, lost: {lost:?}");
            let mut lapis = app.opens(&shared, &seen).await;
            daemon::as_task(&shared, async {
                assert_eq!(lapis.ready(&shared).await, Ok(()), "{case}");
                for (shape, tool) in [
                    (Shape::Rectangle { at, paint: BLUE }, "r"),
                    (Shape::Rectangle { at, paint: Paint::plain(red) }, "r"),
                    (Shape::Ellipse { at, paint: BLUE }, "o"),
                    (Shape::Polygon { points: ends(), paint: BLUE }, "l"),
                    (Shape::Polygon { points: ends(), paint: Paint::plain(red) }, "l"),
                    (Shape::Line { points: ends(), color: ink, smooth: true }, "p"),
                    (Shape::Line { points: ends(), color: red, smooth: true }, "p"),
                    (Shape::Line { points: ends(), color: ink, smooth: false }, "l"),
                    (Shape::Arrow { from: (400.0, 300.0), to: (600.0, 400.0), color: ink }, "a"),
                    (Shape::Arrow { from: (400.0, 300.0), to: (600.0, 400.0), color: red }, "a"),
                    (Shape::Arrow { from: (400.0, 300.0), to: (600.0, 400.0), color: red }, "a"),
                    (Shape::Text { at: (600.0, 400.0), text: "nome".into(), color: ink, size: Size::Title }, "t"),
                    (Shape::Text { at: (600.0, 400.0), text: "nome".into(), color: red, size: Size::Name }, "t"),
                    (Shape::Rectangle { at, paint: BLUE }, "r"),
                ] {
                    let had = app.now(&seen).drew.len();
                    assert_eq!(lapis.draw(&shared, &shape, &AREA).await, Ok(()), "{shape:?} {case}");
                    assert_eq!(app.now(&seen).drew[had..], [tool], "{shape:?} {case}");
                }
                lapis.ends(&shared).await;
            })
            .await;
            let left = app.now(&seen);
            assert_eq!((left.tool.as_str(), left.locked, left.has_a_panel()), ("v", locked, false), "as the user had it, {case}");
            assert!(!left.repainted, "a shape got the colour of the next one, {case}");
            assert!(!left.is_other_arrow, "{case}");
            for button in ["Architect", "Sharp", "Solid", "Center", "Medium", "Large"] {
                assert!(left.pressed.iter().any(|pressed| pressed == button), "{button}: {:?}, {case}", left.pressed);
            }
        }
    }

    /// The panels of the rectangle and of the line are the same, and the one of the ellipse has only less than both.
    #[test]
    fn with_a_key_lost_on_the_way_no_shape_comes_out_as_another() {
        crate::daemon::tests::stack::stays_within("lapis::with_a_key_lost_on_the_way_no_shape_comes_out_as_another", with_a_key_lost_on_the_way_no_shape_comes_out_as_another_now);
    }

    async fn with_a_key_lost_on_the_way_no_shape_comes_out_as_another_now() {
        let at = Rect { x: 400.0, y: 300.0, w: 200.0, h: 150.0 };
        let red = Paint::plain(Color::new(Hue::Red, 3));
        let of = |key: &str, paint: Paint| match key {
            "r" => Shape::Rectangle { at, paint },
            "o" => Shape::Ellipse { at, paint },
            "a" => Shape::Arrow { from: (400.0, 300.0), to: (600.0, 400.0), color: paint.line },
            _ => Shape::Polygon { points: vec![(400.0, 300.0), (600.0, 300.0), (500.0, 420.0)], paint },
        };
        for (n, (first, then)) in [("r", "o"), ("o", "r"), ("r", "l"), ("l", "r"), ("o", "l"), ("l", "o"), ("a", "o"), ("o", "a")].into_iter().enumerate() {
            for (m, (lost, after, paint, lags)) in [
                (then, 0, BLUE, false),
                (then, 0, BLUE, true),
                // the one after the colours
                (then, 1, red, false),
                ("escape", 0, BLUE, false),
                ("escape", 0, BLUE, true),
                // those that close the colours
                ("escape", 1, red, false),
                ("escape", 2, red, false),
                ("g", 0, red, false),
                ("s", 0, red, false),
            ]
            .into_iter().enumerate() {
                let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-lost-{n}-{m}"), "ok");
                let shared = daemon::tests::acting(&sock);
                let app = Browser { lags, ..Browser::default() };
                let case = format!("{first} and then {then}, without {lost} number {after}, lags: {lags}");
                let mut lapis = app.opens(&shared, &seen).await;
                daemon::as_task(&shared, async {
                    lapis.ready(&shared).await.unwrap();
                    lapis.draw(&shared, &of(first, BLUE), &AREA).await.unwrap();
                    app.will_lose(lost, after, &seen);
                    let mut tries = 0;
                    while let Err(missed) = lapis.draw(&shared, &of(then, paint), &AREA).await {
                        assert!(missed.nothing, "{missed:?}, {case}");
                        assert_eq!(app.now(&seen).drew, [first], "{case}");
                        tries += 1;
                        assert!(tries < 3, "{missed:?}, {case}");
                    }
                })
                .await;
                let now = app.now(&seen);
                assert_eq!(now.drew, [first, then], "{case}");
                assert!(!now.repainted, "{case}");
            }
        }
    }

    /// With the tools that do not stay, a shape that is chosen still would get the colour of the next one.
    #[test]
    fn one_reading_that_came_in_part_does_not_tell_that_nothing_is_chosen() {
        crate::daemon::tests::stack::stays_within("lapis::one_reading_that_came_in_part_does_not_tell_that_nothing_is_chosen", one_reading_that_came_in_part_does_not_tell_that_nothing_is_chosen_now);
    }

    async fn one_reading_that_came_in_part_does_not_tell_that_nothing_is_chosen_now() {
        let (sock, seen) = daemon::tests::fake_comp("lapis-in-part", "ok");
        let shared = daemon::tests::acting(&sock);
        let app = Browser::default();
        app.will_lose("q", 0, &seen);
        let mut lapis = app.opens(&shared, &seen).await;
        daemon::as_task(&shared, async {
            lapis.ready(&shared).await.unwrap();
            for color in [BLUE, Paint::plain(Color::new(Hue::Green, 3)), BLUE] {
                lapis.draw(&shared, &box_at(300.0, color), &AREA).await.unwrap();
            }
        })
        .await;
        // The key that would let go of the shape never comes, and every other reading is without the buttons for what is chosen.
        let now = app.now(&seen);
        assert!(now.selects && now.drew == ["r"; 3]);
        let kept = now.scene();
        let mut part = kept.clone();
        part.elements.retain(|e| !["Duplicate", "Delete"].contains(&e.name.as_str()));
        assert!(lapis.board.holds(&part, Tool::Rectangle) && !lapis.board.holds(&kept, Tool::Rectangle));
        let read = std::cell::Cell::new(0);
        describe_app(move || {
            read.set(read.get() + 1);
            if read.get() % 2 == 1 { part.clone() } else { kept.clone() }
        });
        let from = ops(&seen).len();
        let missed = daemon::as_task(&shared, lapis.draw(&shared, &box_at(500.0, Paint::plain(Color::new(Hue::Red, 3))), &AREA)).await.unwrap_err();
        assert!(missed.nothing, "{missed:?}");
        assert_eq!(told(&seen, from), ["r"], "no colour and no stroke");
    }

    #[test]
    fn a_button_that_did_not_take_the_click_gets_one_more_and_without_it_nothing_is_drawn() {
        crate::daemon::tests::stack::stays_within("lapis::a_button_that_did_not_take_the_click_gets_one_more_and_without_it_nothing_is_drawn", a_button_that_did_not_take_the_click_gets_one_more_and_without_it_nothing_is_drawn_now);
    }

    async fn a_button_that_did_not_take_the_click_gets_one_more_and_without_it_nothing_is_drawn_now() {
        for (lost, name) in [(0, "Architect"), (1, "Sharp")] {
            let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-click-{lost}"), "ok");
            let shared = daemon::tests::acting(&sock);
            let app = Browser::default();
            app.will_lose("click", lost, &seen);
            let mut lapis = app.opens(&shared, &seen).await;
            daemon::as_task(&shared, lapis.ready(&shared)).await.unwrap();
            assert_eq!(app.now(&seen).pressed, ["Architect", "Sharp"], "{name} was lost once");
            assert_eq!(told(&seen, 0).iter().filter(|what| what.starts_with("click")).count(), 3);
            // and one that never takes it
            let sees = Arc::clone(&seen);
            lapis.eyes = Eyes::Told(Box::new(move |sign| !matches!(sign, Sign::Took(names) if names[0] == name) && Browser::default().now(&sees).tells(sign)));
            let missed = daemon::as_task(&shared, lapis.ready(&shared)).await.unwrap_err();
            assert!(missed.nothing && missed.why.contains(name), "{missed:?}");
        }
        // what only changes how the shape looks holds nothing back
        let (shared, seen, mut lapis) = taken("click-solid").await;
        let sees = Arc::clone(&seen);
        lapis.eyes = Eyes::Told(Box::new(move |sign| !matches!(sign, Sign::Took(["Solid", ..])) && Browser::default().now(&sees).tells(sign)));
        daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap();
        let now = Browser::default().now(&seen);
        assert_eq!((now.pressed.iter().filter(|name| *name == "Solid").count(), now.drew), (2, vec!["r".to_string()]));
    }

    fn round() -> Shape {
        let corners = (0..24).map(|i| f64::from(i) * std::f64::consts::TAU / 24.0).map(|a| (500.0 + 200.0 * a.cos(), 300.0 + 200.0 * a.sin()));
        Shape::Polygon { points: corners.collect(), paint: BLUE }
    }

    async fn slow(name: &str, ms: u64) -> (Arc<Mutex<SharedState>>, Arc<Shut<Vec<Value>>>, Browser, Lapis) {
        let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-{name}"), "ok");
        let shared = daemon::tests::acting(&sock);
        let app = Browser::slow(ms, &seen);
        let mut lapis = app.opens(&shared, &seen).await;
        daemon::as_task(&shared, lapis.ready(&shared)).await.unwrap();
        (shared, seen, app, lapis)
    }

    /// Whatever the page takes for a click, what waits there is less than a stop has.
    #[test]
    fn no_more_waits_in_the_page_than_a_stop_has_time_for() {
        crate::daemon::tests::stack::stays_within("lapis::no_more_waits_in_the_page_than_a_stop_has_time_for", no_more_waits_in_the_page_than_a_stop_has_time_for_now);
    }

    async fn no_more_waits_in_the_page_than_a_stop_has_time_for_now() {
        for (ms, most) in [(3, 200), (10, 200), (14, 200), (20, 200)] {
            let (shared, seen, app, mut lapis) = slow(&format!("queue-{ms}"), ms).await;
            let mut first = 0;
            daemon::as_task(&shared, async {
                for n in 0..10 {
                    assert_eq!(lapis.draw(&shared, &round(), &AREA).await, Ok(()), "{ms} {n}");
                    if n == 1 {
                        // Two signs, and it knows the page.
                        first = ops(&seen).len();
                    }
                }
                assert!(lapis.settles(&shared).await);
            })
            .await;
            assert_eq!(app.now(&seen).drew, ["l"; 10], "{ms}");
            let page = app.page.as_ref().unwrap();
            let from = if ms > COST as u64 { first } else { 0 };
            assert!(page.waited(from) <= Duration::from_millis(most), "{ms}: {:?}", page.waited(from));
        }
    }

    /// It is at 25 clicks for 75 ms, less than what may wait: they go out as fast as they can.
    #[test]
    fn a_fast_page_is_not_held_back() {
        crate::daemon::tests::stack::stays_within("lapis::a_fast_page_is_not_held_back", a_fast_page_is_not_held_back_now);
    }

    async fn a_fast_page_is_not_held_back_now() {
        let (shared, seen, _app, mut lapis) = slow("fast", 3).await;
        daemon::as_task(&shared, async {
            for _ in 0..4 {
                lapis.draw(&shared, &round(), &AREA).await.unwrap();
            }
            assert!(lapis.queue.cost < 7.0, "{}", lapis.queue.cost);
            let began = Instant::now();
            let from = ops(&seen).len();
            lapis.draw(&shared, &round(), &AREA).await.unwrap();
            assert!(ops(&seen).len() - from >= 26 && began.elapsed() < Duration::from_millis(300), "{:?}", began.elapsed());
        })
        .await;
    }

    #[test]
    fn a_page_that_gets_slower_is_known_after_the_next_sign() {
        crate::daemon::tests::stack::stays_within("lapis::a_page_that_gets_slower_is_known_after_the_next_sign", a_page_that_gets_slower_is_known_after_the_next_sign_now);
    }

    async fn a_page_that_gets_slower_is_known_after_the_next_sign_now() {
        let (shared, seen, app, mut lapis) = slow("slower", 6).await;
        let page = Arc::clone(app.page.as_ref().unwrap());
        daemon::as_task(&shared, async {
            for _ in 0..3 {
                lapis.draw(&shared, &round(), &AREA).await.unwrap();
            }
            *page.each.lock().unwrap() = Duration::from_millis(18);
            lapis.draw(&shared, &round(), &AREA).await.unwrap();
            let from = ops(&seen).len();
            for _ in 0..4 {
                lapis.draw(&shared, &round(), &AREA).await.unwrap();
            }
            assert!(page.waited(from) <= Duration::from_millis(200), "{:?} at {} ms", page.waited(from), lapis.queue.cost);
        })
        .await;
        assert_eq!(app.now(&seen).drew, ["l"; 8]);
    }

    /// The tree tells of the tool before for as long as the page is at the corners of the polygons.
    #[test]
    fn on_a_page_that_is_behind_each_shape_comes_once_and_all_is_left_as_it_was() {
        crate::daemon::tests::stack::stays_within("lapis::on_a_page_that_is_behind_each_shape_comes_once_and_all_is_left_as_it_was", on_a_page_that_is_behind_each_shape_comes_once_and_all_is_left_as_it_was_now);
    }

    async fn on_a_page_that_is_behind_each_shape_comes_once_and_all_is_left_as_it_was_now() {
        let (shared, seen, app, mut lapis) = slow("behind", 15).await;
        let (at, ink) = (Rect { x: 400.0, y: 300.0, w: 200.0, h: 150.0 }, Color::new(Hue::Black, 3));
        let wave = || (0..30).map(|i| (400.0 + 6.0 * f64::from(i), 300.0 + 20.0 * f64::from(i % 5))).collect();
        daemon::as_task(&shared, async {
            for shape in [
                round(),
                Shape::Ellipse { at, paint: BLUE },
                round(),
                Shape::Arrow { from: (400.0, 300.0), to: (600.0, 400.0), color: ink },
                round(),
                Shape::Line { points: wave(), color: ink, smooth: true },
                round(),
                Shape::Text { at: (600.0, 400.0), text: "nome".into(), color: ink, size: Size::Title },
                Shape::Rectangle { at, paint: BLUE },
            ] {
                assert_eq!(lapis.draw(&shared, &shape, &AREA).await, Ok(()), "{shape:?}");
            }
            assert!(lapis.settles(&shared).await);
            assert_eq!(app.now(&seen).drew, ["l", "o", "l", "a", "l", "p", "l", "t", "r"]);
            lapis.undo(&shared).await.unwrap();
            assert!(lapis.settles(&shared).await, "also after an undo, with no tool in hand for sure");
            assert_eq!(app.page.as_ref().unwrap().left(), Duration::ZERO, "it took all");
            lapis.ends(&shared).await;
        })
        .await;
        let now = app.now(&seen);
        assert_eq!((now.tool.as_str(), now.locked, now.open), ("v", false, None));
        assert!(!now.repainted && !now.is_other_arrow);
    }

    /// The button has the keyboard from the sign before until the page takes a click on the board. Read then, it told of a sign 1 ms after
    /// the click, with up to 20 corners left (70 of 70, 25/12/2026).
    #[test]
    fn a_sign_of_before_is_not_taken_for_a_new_one() {
        crate::daemon::tests::stack::stays_within("lapis::a_sign_of_before_is_not_taken_for_a_new_one", a_sign_of_before_is_not_taken_for_a_new_one_now);
    }

    async fn a_sign_of_before_is_not_taken_for_a_new_one_now() {
        let (shared, seen, app, mut lapis) = slow("old-sign", 5).await;
        let page = Arc::clone(app.page.as_ref().unwrap());
        let triangle = Shape::Polygon { points: vec![(400.0, 300.0), (500.0, 300.0), (450.0, 380.0)], paint: BLUE };
        daemon::as_task(&shared, async {
            lapis.draw(&shared, &triangle, &AREA).await.unwrap();
            assert!(lapis.settles(&shared).await);
            *page.each.lock().unwrap() = Duration::from_millis(120);
            for _ in 0..4 {
                // As a page that is slower than it told.
                lapis.queue.cost = 5.0;
                lapis.draw(&shared, &triangle, &AREA).await.unwrap();
                assert!(lapis.is(&shared, Sign::Took(lapis.board.plain[0])).await == Some(true) && page.left() > Duration::from_millis(100), "the old one is there still");
                assert!(lapis.settles(&shared).await);
                assert_eq!(page.left(), Duration::ZERO);
                assert!(lapis.queue.cost >= 5.0, "{}", lapis.queue.cost);
            }
        })
        .await;
        assert_eq!(app.now(&seen).drew, ["l"; 5]);
    }

    #[test]
    fn a_sign_that_was_lost_on_the_way_is_asked_for_again_and_teaches_nothing() {
        crate::daemon::tests::stack::stays_within("lapis::a_sign_that_was_lost_on_the_way_is_asked_for_again_and_teaches_nothing", a_sign_that_was_lost_on_the_way_is_asked_for_again_and_teaches_nothing_now);
    }

    async fn a_sign_that_was_lost_on_the_way_is_asked_for_again_and_teaches_nothing_now() {
        let (shared, seen, app, mut lapis) = slow("lost-sign", 10).await;
        lapis.queue.cost = 10.0;
        daemon::as_task(&shared, async {
            app.will_lose("click", 1, &seen);
            // The first click on the panel is for the even fill.
            assert_eq!(lapis.draw(&shared, &round(), &AREA).await, Ok(()));
        })
        .await;
        assert!((6.0..14.0).contains(&lapis.queue.cost), "{}", lapis.queue.cost);
        assert_eq!(told(&seen, 0).iter().filter(|what| what.starts_with("click 120")).count(), 5, "Architect, Sharp, Solid and two for the sign");
    }

    /// The colours are open for a moment, and what goes on the board then would only close them.
    #[test]
    fn the_pencil_and_the_text_tell_by_the_colours_which_are_closed_after_it() {
        crate::daemon::tests::stack::stays_within("lapis::the_pencil_and_the_text_tell_by_the_colours_which_are_closed_after_it", the_pencil_and_the_text_tell_by_the_colours_which_are_closed_after_it_now);
    }

    async fn the_pencil_and_the_text_tell_by_the_colours_which_are_closed_after_it_now() {
        let ink = Color::new(Hue::Black, 3);
        for (name, shape, tool) in [
            ("p", Shape::Line { points: (0..30).map(|i| (400.0 + 6.0 * f64::from(i), 300.0 + 20.0 * f64::from(i % 5))).collect(), color: ink, smooth: true }, Tool::Pencil),
            ("t", Shape::Text { at: (600.0, 400.0), text: "nome".into(), color: ink, size: Size::Name }, Tool::Text),
        ] {
            for lost in [None, Some(1)] {
                let (shared, seen, app, mut lapis) = slow(&format!("colors-{name}-{}", lost.is_some()), 5).await;
                daemon::as_task(&shared, async {
                    lapis.draw(&shared, &shape, &AREA).await.unwrap();
                    assert_eq!(lapis.tool, Some(tool));
                    // The next one of the same tool.
                    lapis.takes(&shared, tool).await.unwrap();
                    let from = ops(&seen).len();
                    if let Some(after) = lost {
                        app.will_lose("click", after, &seen);
                    }
                    assert!(lapis.settles(&shared).await, "{name}");
                    let sent = told(&seen, from);
                    assert_eq!((sent.len(), sent.last().unwrap() == "escape"), if lost.is_some() { (3, true) } else { (2, false) }, "{sent:?}");
                    assert!(app.now(&seen).open.is_none());
                    lapis.draw(&shared, &shape, &AREA).await.unwrap();
                })
                .await;
                assert_eq!(app.now(&seen).drew, [name, name]);
            }
        }
    }

    /// The next shape would become corners of the line, and an escape would end it as something else.
    #[test]
    fn a_lost_click_that_was_to_close_a_line_stops_the_drawing() {
        crate::daemon::tests::stack::stays_within("lapis::a_lost_click_that_was_to_close_a_line_stops_the_drawing", a_lost_click_that_was_to_close_a_line_stops_the_drawing_now);
    }

    async fn a_lost_click_that_was_to_close_a_line_stops_the_drawing_now() {
        let triangle = Shape::Polygon { points: vec![(400.0, 300.0), (500.0, 300.0), (450.0, 380.0)], paint: BLUE };
        let (at, red) = (Rect { x: 400.0, y: 300.0, w: 200.0, h: 150.0 }, Paint::plain(Color::new(Hue::Red, 3)));
        for (n, (first, lost, then)) in [(round(), 24, None), (triangle.clone(), 3, Some(Shape::Ellipse { at, paint: BLUE })), (triangle, 3, Some(Shape::Polygon { points: vec![(300.0, 300.0), (380.0, 300.0), (350.0, 380.0)], paint: red }))].into_iter().enumerate() {
            let (shared, seen, mut lapis) = taken(&format!("unclosed-{n}")).await;
            let app = Browser::default();
            let (sees, how) = (Arc::clone(&seen), app.clone());
            lapis.eyes = Eyes::Told(Box::new(move |sign| how.now(&sees).tells(sign)));
            app.will_lose("corner", lost, &seen);
            daemon::as_task(&shared, async {
                let mut went = lapis.draw(&shared, &first, &AREA).await;
                if let Some(then) = &then {
                    assert_eq!(went, Ok(()), "nobody has asked yet");
                    went = lapis.draw(&shared, then, &AREA).await;
                }
                assert_eq!(went.unwrap_err().why, SILENT);
                assert!(lapis.is_stuck() && !lapis.settles(&shared).await);
                let from = ops(&seen).len();
                assert!(lapis.draw(&shared, &box_at(300.0, BLUE), &AREA).await.is_err());
                assert_eq!(ops(&seen).len(), from, "nothing more goes on the board");
            })
            .await;
            assert!(app.now(&seen).drew.is_empty(), "{n}");
        }
    }

    /// The panel is the one of a chosen shape, which a line that is open may have as well: only the words are left to tell.
    #[test]
    fn one_reading_without_the_words_does_not_tell_that_a_line_is_closed() {
        crate::daemon::tests::stack::stays_within("lapis::one_reading_without_the_words_does_not_tell_that_a_line_is_closed", one_reading_without_the_words_does_not_tell_that_a_line_is_closed_now);
    }

    async fn one_reading_without_the_words_does_not_tell_that_a_line_is_closed_now() {
        for (name, without, closed) in [("open", 1, false), ("closed", usize::MAX, true)] {
            let (shared, _seen, mut lapis) = taken(&format!("words-{name}")).await;
            let read = std::sync::atomic::AtomicUsize::new(0);
            lapis.eyes = Eyes::Told(Box::new(move |sign| sign == Sign::WaitsForACorner && read.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= without));
            describe_screen(Some(Light { tool: "v".into(), selects: true, drew: vec!["l".into()], ..Light::default() }.scene()));
            assert_eq!(daemon::as_task(&shared, lapis.is_closed(&shared)).await, closed, "{name}");
        }
    }

    /// The wait for the sign is long, and a stop does not wait for its end.
    #[test]
    fn a_stop_while_the_page_is_silent_ends_it_at_once_and_nothing_goes_out_after_it() {
        crate::daemon::tests::stack::stays_within("lapis::a_stop_while_the_page_is_silent_ends_it_at_once_and_nothing_goes_out_after_it", a_stop_while_the_page_is_silent_ends_it_at_once_and_nothing_goes_out_after_it_now);
    }

    async fn a_stop_while_the_page_is_silent_ends_it_at_once_and_nothing_goes_out_after_it_now() {
        let (shared, seen, app, mut lapis) = slow("silent", 5).await;
        daemon::as_task(&shared, async {
            lapis.draw(&shared, &box_at(300.0, BLUE), &AREA).await.unwrap();
            *app.page.as_ref().unwrap().each.lock().unwrap() = Duration::from_secs(60);
            let began = Instant::now();
            assert!(tokio::time::timeout(Duration::from_millis(100), lapis.settles(&shared)).await.is_err());
            assert!(began.elapsed() < Duration::from_millis(200), "{:?}", began.elapsed());
            let from = ops(&seen).len();
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert_eq!(ops(&seen).len(), from);
            // and without a stop it gives up, once
            assert!(!lapis.settles(&shared).await && lapis.is_stuck());
        })
        .await;
    }

    #[test]
    fn a_stop_in_the_middle_of_the_corners_leaves_less_in_the_page_than_it_has_time_for() {
        crate::daemon::tests::stack::stays_within("lapis::a_stop_in_the_middle_of_the_corners_leaves_less_in_the_page_than_it_has_time_for", a_stop_in_the_middle_of_the_corners_leaves_less_in_the_page_than_it_has_time_for_now);
    }

    async fn a_stop_in_the_middle_of_the_corners_leaves_less_in_the_page_than_it_has_time_for_now() {
        let (shared, seen, app, mut lapis) = slow("stop-queue", 14).await;
        let page = Arc::clone(app.page.as_ref().unwrap());
        daemon::as_task(&shared, lapis.draw(&shared, &round(), &AREA)).await.unwrap();
        for ms in [40, 90, 150, 230] {
            let draws = async {
                loop {
                    lapis.draw(&shared, &round(), &AREA).await.unwrap();
                }
            };
            assert!(daemon::as_task(&shared, tokio::time::timeout(Duration::from_millis(ms), draws)).await.is_err());
            tokio::time::sleep(Duration::from_millis(5)).await;
            let (sent, left) = (ops(&seen).len(), page.left());
            assert!(left < Duration::from_millis(200), "{ms}: {left:?}");
            tokio::time::sleep(Duration::from_millis(250)).await;
            assert_eq!((ops(&seen).len(), page.done()), (sent, sent), "{ms}");
            daemon::as_task(&shared, closes_what_was_left(&shared)).await.unwrap();
            lapis.queue.ends();
            (lapis.tool, lapis.unclosed) = (None, false);
        }
    }

    /// The panel of the tool before stays, and nothing says that it is an old one.
    #[test]
    fn a_page_that_takes_no_more_keys_gets_no_shape() {
        crate::daemon::tests::stack::stays_within("lapis::a_page_that_takes_no_more_keys_gets_no_shape", a_page_that_takes_no_more_keys_gets_no_shape_now);
    }

    async fn a_page_that_takes_no_more_keys_gets_no_shape_now() {
        for (first, then) in [("r", "o"), ("o", "r")] {
            let (shared, seen, mut lapis) = taken(&format!("deaf-{first}")).await;
            let at = Rect { x: 400.0, y: 300.0, w: 200.0, h: 150.0 };
            let of = |key: &str| if key == "r" { Shape::Rectangle { at, paint: BLUE } } else { Shape::Ellipse { at, paint: BLUE } };
            daemon::as_task(&shared, lapis.draw(&shared, &of(first), &AREA)).await.unwrap();
            describe_screen(Some(Browser::default().now(&seen).scene()));
            let from = ops(&seen).len();
            let missed = daemon::as_task(&shared, lapis.draw(&shared, &of(then), &AREA)).await.unwrap_err();
            assert!(missed.nothing, "{missed:?}");
            assert!(told(&seen, from).iter().all(|what| what == "escape"), "{:?}", told(&seen, from));
        }
    }

    const AREA: Area = Area { x: 0.0, y: 0.0, w: 1000.0, h: 600.0 };
    const BLUE: Paint = Paint::plain(Color::new(Hue::Blue, 3));

    fn box_at(x: f64, paint: Paint) -> Shape {
        Shape::Rectangle { at: Rect { x, y: 300.0, w: 80.0, h: 60.0 }, paint }
    }

    /// What went out since `from`, in short.
    fn told(seen: &Shut<Vec<Value>>, from: usize) -> Vec<String> {
        let short = |op: &Value| match op["type"].as_str().unwrap() {
            "key_combo" => op["keys"].as_array().unwrap().iter().map(|key| key.as_str().unwrap().to_lowercase()).collect::<Vec<_>>().join("+"),
            "pointer_click" => format!("click {} {}", op["x"], op["y"]),
            "pointer_button" => (if op["pressed"] == true { "down" } else { "up" }).into(),
            "pointer_move_abs" => format!("to {} {}", op["x"], op["y"]),
            other => format!("{other} {}", op["text"].as_str().unwrap_or_default()),
        };
        ops(seen)[from..].iter().map(short).collect()
    }

    #[test]
    fn a_colour_and_a_tool_are_chosen_once_and_a_form_goes_through_its_two_points() {
        crate::daemon::tests::stack::stays_within("lapis::a_colour_and_a_tool_are_chosen_once_and_a_form_goes_through_its_two_points", a_colour_and_a_tool_are_chosen_once_and_a_form_goes_through_its_two_points_now);
    }

    async fn a_colour_and_a_tool_are_chosen_once_and_a_form_goes_through_its_two_points_now() {
        let (shared, seen, mut lapis) = taken("once").await;
        let from = ops(&seen).len();
        daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap();
        let first = told(&seen, from);
        let stroke = ["to 300.0 300.0", "down", "to 380.0 360.0", "up"];
        assert_eq!(first[first.len() - 4..], stroke, "{first:?}");
        assert!(first.windows(2).any(|two| two[0] == "g" && two[1] == "s") && first.iter().filter(|key| key.starts_with("shift")).count() == 2, "{first:?}");
        let from = ops(&seen).len();
        daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap();
        assert_eq!(told(&seen, from), [&["r"][..], &stroke].concat(), "all of it is chosen already, and the key lets go of the shape before");
        // one undo for each shape of this drawing, and there is none for what was there before
        for _ in 0..2 {
            daemon::as_task(&shared, lapis.undo(&shared)).await.unwrap();
        }
        assert!(daemon::as_task(&shared, lapis.undo(&shared)).await.is_err_and(|missed| missed.nothing));
    }

    /// The line that a stop left open in `window`, as the hands write it down.
    pub(crate) async fn left_open(shared: &Arc<Mutex<SharedState>>, window: &str) {
        let mut st = shared.lock().await;
        let title = st.wm_state.windows[0].title.clone();
        st.open_line = Some(Left { window: window.into(), title });
    }

    /// The board is not empty after a stop, so the next request draws with the lines of the model and never makes the app ready.
    #[test]
    fn the_first_act_after_a_stop_closes_the_line_once_and_only_in_its_window() {
        crate::daemon::tests::stack::stays_within("lapis::the_first_act_after_a_stop_closes_the_line_once_and_only_in_its_window", the_first_act_after_a_stop_closes_the_line_once_and_only_in_its_window_now);
    }

    async fn the_first_act_after_a_stop_closes_the_line_once_and_only_in_its_window_now() {
        let (shared, seen, lapis) = taken("left-open").await;
        let closes = || daemon::as_task(&shared, closes_what_was_left(&shared));
        let from = ops(&seen).len();
        closes().await.unwrap();
        assert!(told(&seen, from).is_empty(), "nothing is open");
        left_open(&shared, "another").await;
        closes().await.unwrap();
        assert!(told(&seen, from).is_empty() && shared.lock().await.open_line.is_some(), "it is not in front");
        left_open(&shared, &lapis.window).await;
        closes().await.unwrap();
        closes().await.unwrap();
        assert_eq!(told(&seen, from), ["escape"]);
        // and a polygon that was closed leaves nothing to close
        let mut lapis = lapis;
        let triangle = Shape::Polygon { points: vec![(400.0, 300.0), (500.0, 300.0), (450.0, 380.0)], paint: BLUE };
        daemon::as_task(&shared, lapis.draw(&shared, &triangle, &AREA)).await.unwrap();
        assert!(shared.lock().await.open_line.is_none());
    }

    /// The title and the tools of the board are there, and the address is another one.
    #[tokio::test]
    async fn a_page_with_another_address_takes_no_scene() {
        let (shared, seen, _) = taken("other-address").await;
        let sees = async || daemon::as_task(&shared, async { Lapis::sees(&shared, crate::actions::refresh_scene(&shared, "test").await).await }).await.is_some();
        assert!(sees().await);
        let from = ops(&seen).len();
        crate::scene::tests::ON_THE_BOARD.set(false);
        let there = sees().await;
        crate::scene::tests::ON_THE_BOARD.set(true);
        assert!(!there && told(&seen, from).is_empty());
    }

    /// The escape would close something of the user there, and the line would count as closed.
    #[test]
    fn another_page_of_the_same_window_gets_no_escape_and_the_line_is_still_known() {
        crate::daemon::tests::stack::stays_within("lapis::another_page_of_the_same_window_gets_no_escape_and_the_line_is_still_known", another_page_of_the_same_window_gets_no_escape_and_the_line_is_still_known_now);
    }

    async fn another_page_of_the_same_window_gets_no_escape_and_the_line_is_still_known_now() {
        let (shared, seen, lapis) = taken("other-page").await;
        let closes = || daemon::as_task(&shared, closes_what_was_left(&shared));
        let calls = async |title: &str| shared.lock().await.wm_state.windows[0].title = title.into();
        calls("Excalidraw Whiteboard - Chromium").await;
        left_open(&shared, &lapis.window).await;
        let from = ops(&seen).len();
        calls("Planilha de custos - Chromium").await;
        closes().await.unwrap();
        assert!(told(&seen, from).is_empty(), "{:?}", told(&seen, from));
        assert!(shared.lock().await.open_line.is_some(), "it is open still");
        // the same board, which got a name meanwhile
        calls("Casa - Excalidraw - Chromium").await;
        closes().await.unwrap();
        assert_eq!(told(&seen, from), ["escape"]);
        assert!(shared.lock().await.open_line.is_none());
    }

    #[test]
    fn nothing_is_drawn_while_the_line_before_does_not_close() {
        crate::daemon::tests::stack::stays_within("lapis::nothing_is_drawn_while_the_line_before_does_not_close", nothing_is_drawn_while_the_line_before_does_not_close_now);
    }

    async fn nothing_is_drawn_while_the_line_before_does_not_close_now() {
        let (shared, seen, mut lapis) = taken("does-not-close").await;
        {
            // this one turns down all that is sent to it
            let mut st = shared.lock().await;
            st.wm_state.windows[0].id = "half".into();
            st.wm_state.focused_window = Some("half".into());
        }
        lapis.window = "half".into();
        left_open(&shared, "half").await;
        let from = ops(&seen).len();
        let missed = daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap_err();
        assert!(missed.nothing && missed.why.starts_with(STAYS_OPEN), "{missed:?}");
        daemon::as_task(&shared, lapis.ends(&shared)).await;
        assert_eq!(told(&seen, from), ["escape", "escape"], "and nothing after it, not even to tidy up");
        assert!(shared.lock().await.open_line.is_some());
    }

    /// Its corners are undone one by one, and the rest of it would stay on the board.
    #[test]
    fn a_shape_by_corners_is_not_taken_back_and_neither_is_what_is_under_it() {
        crate::daemon::tests::stack::stays_within("lapis::a_shape_by_corners_is_not_taken_back_and_neither_is_what_is_under_it", a_shape_by_corners_is_not_taken_back_and_neither_is_what_is_under_it_now);
    }

    async fn a_shape_by_corners_is_not_taken_back_and_neither_is_what_is_under_it_now() {
        let (shared, seen, mut lapis) = taken("corners").await;
        let triangle = Shape::Polygon { points: vec![(400.0, 300.0), (500.0, 300.0), (450.0, 380.0)], paint: BLUE };
        for (shape, left) in [(&box_at(300.0, BLUE), 1), (&triangle, 0), (&box_at(300.0, BLUE), 1)] {
            daemon::as_task(&shared, lapis.draw(&shared, shape, &AREA)).await.unwrap();
            assert_eq!(lapis.takes_back(), left, "{shape:?}");
        }
        daemon::as_task(&shared, lapis.undo(&shared)).await.unwrap();
        let from = ops(&seen).len();
        assert!(daemon::as_task(&shared, lapis.undo(&shared)).await.is_err_and(|missed| missed.nothing));
        assert_eq!(ops(&seen).len(), from);
    }

    /// What the user has out of sight is not seen before a scene, and would come under it if the view went on.
    #[test]
    fn no_shape_scrolls_zooms_or_moves_the_board() {
        crate::daemon::tests::stack::stays_within("lapis::no_shape_scrolls_zooms_or_moves_the_board", no_shape_scrolls_zooms_or_moves_the_board_now);
    }

    async fn no_shape_scrolls_zooms_or_moves_the_board_now() {
        let (shared, seen, mut lapis) = taken("view").await;
        let (at, ink) = (Rect { x: 400.0, y: 300.0, w: 200.0, h: 150.0 }, Color::new(Hue::Black, 3));
        let ends = || vec![(400.0, 300.0), (600.0, 300.0), (500.0, 420.0)];
        for shape in [
            Shape::Ellipse { at, paint: BLUE },
            Shape::Rectangle { at, paint: BLUE },
            Shape::Polygon { points: ends(), paint: BLUE },
            Shape::Line { points: ends(), color: ink, smooth: true },
            Shape::Line { points: ends(), color: ink, smooth: false },
            Shape::Arrow { from: (400.0, 300.0), to: (600.0, 400.0), color: ink },
            Shape::Text { at: (600.0, 400.0), text: "nome".into(), color: ink, size: Size::Title },
        ] {
            daemon::as_task(&shared, lapis.draw(&shared, &shape, &AREA)).await.unwrap();
        }
        daemon::as_task(&shared, async {
            lapis.undo(&shared).await.unwrap();
            lapis.ends(&shared).await;
        })
        .await;
        let mut tool = String::new();
        for op in ops(&seen) {
            match op["type"].as_str().unwrap() {
                "key_combo" => {
                    let keys: Vec<String> = op["keys"].as_array().unwrap().iter().map(|key| key.as_str().unwrap().to_lowercase()).collect();
                    let keys = keys.join("+");
                    let is_known = ["escape", "enter", "return", "ctrl+z", "control_l+z"].contains(&keys.as_str()) || keys.starts_with("shift") || keys.len() == 1 && keys != "h";
                    assert!(is_known, "{keys}");
                    if ["r", "o", "a", "l", "p", "t", "v"].contains(&keys.as_str()) {
                        tool = keys;
                    }
                }
                "pointer_button" => assert!(op["button"] != "middle" && op["button"] != "right" && tool != "v", "a drag with nothing chosen: {op}"),
                "pointer_click" => assert!(op["button"] != "middle" && op["button"] != "right", "{op}"),
                "pointer_move_abs" | "type_text" => {}
                other => panic!("{other}"),
            }
        }
    }

    #[test]
    fn the_lock_is_taken_off_once_and_only_when_it_is_ours() {
        crate::daemon::tests::stack::stays_within("lapis::the_lock_is_taken_off_once_and_only_when_it_is_ours", the_lock_is_taken_off_once_and_only_when_it_is_ours_now);
    }

    async fn the_lock_is_taken_off_once_and_only_when_it_is_ours_now() {
        let locks = |seen: &Shut<Vec<Value>>| told(seen, 0).iter().filter(|key| *key == "q").count();
        let (shared, seen, mut lapis) = taken("lock").await;
        assert_eq!(locks(&seen), 1);
        for _ in 0..2 {
            daemon::as_task(&shared, lapis.ends(&shared)).await;
            assert_eq!(locks(&seen), 2);
        }
        // one that was never made ready
        let (shared, seen, mut lapis) = taken("lock-not-ours").await;
        lapis.locked = false;
        daemon::as_task(&shared, lapis.ends(&shared)).await;
        assert_eq!(locks(&seen), 1);
        // the user took it off meanwhile
        let (shared, seen, mut lapis) = taken("lock-gone").await;
        assert!(Browser::default().now(&seen).locked);
        seen.lock().unwrap().push(json!({ "op": "dive_input", "ops": [{ "type": "key_combo", "keys": ["q"] }] }));
        assert!(!Browser::default().now(&seen).locked);
        daemon::as_task(&shared, lapis.ends(&shared)).await;
        assert!(!Browser::default().now(&seen).locked, "{:?}", told(&seen, 0));
    }

    /// The next drawing takes it off at its end, and does not take it for the wish of the user.
    #[test]
    fn the_lock_that_a_stop_left_goes_with_the_next_drawing_and_that_of_the_user_stays() {
        crate::daemon::tests::stack::stays_within("lapis::the_lock_that_a_stop_left_goes_with_the_next_drawing_and_that_of_the_user_stays", the_lock_that_a_stop_left_goes_with_the_next_drawing_and_that_of_the_user_stays_now);
    }

    async fn the_lock_that_a_stop_left_goes_with_the_next_drawing_and_that_of_the_user_stays_now() {
        for (name, ours) in [("ours", true), ("theirs", false)] {
            let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-left-locked-{name}"), "ok");
            let shared = daemon::tests::acting(&sock);
            let app = Browser { locked: !ours, ..Browser::default() };
            let mut lapis = app.opens(&shared, &seen).await;
            daemon::as_task(&shared, lapis.ready(&shared)).await.unwrap();
            // A stop drops them.
            drop(lapis);
            assert!(app.now(&seen).locked);
            assert_eq!(shared.lock().await.left_locked.is_some(), ours, "{name}");
            let mut lapis = app.opens(&shared, &seen).await;
            daemon::as_task(&shared, async {
                lapis.ready(&shared).await.unwrap();
                assert!(app.now(&seen).locked, "{name}: the tools stay for the drawing");
                lapis.ends(&shared).await;
            })
            .await;
            assert_eq!(app.now(&seen).locked, !ours, "{name}");
            assert!(shared.lock().await.left_locked.is_none(), "{name}");
        }
    }

    /// Between two requests: once the one before gave it back, it is theirs alone. And one that they took off after a stop stays off.
    #[test]
    fn a_lock_that_the_user_turns_on_or_off_between_two_requests_is_left_as_they_have_it() {
        crate::daemon::tests::stack::stays_within("lapis::a_lock_that_the_user_turns_on_or_off_between_two_requests_is_left_as_they_have_it", a_lock_that_the_user_turns_on_or_off_between_two_requests_is_left_as_they_have_it_now);
    }

    async fn a_lock_that_the_user_turns_on_or_off_between_two_requests_is_left_as_they_have_it_now() {
        for (name, stopped, locked) in [("on-after-an-end", false, true), ("off-after-a-stop", true, false)] {
            let (shared, seen, mut lapis) = taken(&format!("between-{name}")).await;
            let app = Browser::default();
            if !stopped {
                daemon::as_task(&shared, lapis.ends(&shared)).await;
            }
            drop(lapis);
            seen.lock().unwrap().push(json!({ "op": "dive_input", "ops": [{ "type": "key_combo", "keys": ["q"] }] }));
            assert_eq!(app.now(&seen).locked, locked, "{name}");
            // by the pointer
            let (sees, how) = (Arc::clone(&seen), app.clone());
            EYES.set(Some(Eyes::Told(Box::new(move |sign| how.now(&sees).tells(sign)))));
            let from = ops(&seen).len();
            daemon::as_task(&shared, gives_the_lock_back(&shared)).await;
            assert_eq!(app.now(&seen).locked, locked, "{name}, by the pointer");
            assert!(stopped || ops(&seen).len() == from, "{name}: it does not even ask");
            // and by a drawing
            let mut lapis = app.opens(&shared, &seen).await;
            daemon::as_task(&shared, async {
                lapis.ready(&shared).await.unwrap();
                lapis.draw(&shared, &box_at(300.0, BLUE), &AREA).await.unwrap();
                lapis.ends(&shared).await;
            })
            .await;
            assert_eq!(app.now(&seen).locked, locked, "{name}, by a drawing");
        }
    }

    /// The board has the half of a drawing on it, so the next request works with the pointer and makes nothing ready.
    #[test]
    fn the_first_act_after_a_stop_puts_the_lock_back_once_and_never_over_what_is_chosen() {
        crate::daemon::tests::stack::stays_within("lapis::the_first_act_after_a_stop_puts_the_lock_back_once_and_never_over_what_is_chosen", the_first_act_after_a_stop_puts_the_lock_back_once_and_never_over_what_is_chosen_now);
    }

    async fn the_first_act_after_a_stop_puts_the_lock_back_once_and_never_over_what_is_chosen_now() {
        let (shared, seen, lapis) = taken("lock-back").await;
        drop(lapis);
        let app = Browser::default();
        let gives = async || {
            let (sees, how) = (Arc::clone(&seen), app.clone());
            EYES.set(Some(Eyes::Told(Box::new(move |sign| how.now(&sees).tells(sign)))));
            let from = ops(&seen).len();
            daemon::as_task(&shared, gives_the_lock_back(&shared)).await;
            ops(&seen).len() - from
        };
        // the user has a shape in hand
        describe_screen(Some(Light { tool: "v".into(), selects: true, drew: vec!["r".into()], ..Light::default() }.scene()));
        assert_eq!(gives().await, 0);
        assert!(shared.lock().await.left_locked.is_some(), "for the next one");
        // another page of the same window
        let calls = async |title: &str| shared.lock().await.wm_state.windows[0].title = title.into();
        calls("Planilha de custos - Chromium").await;
        assert_eq!(gives().await, 0);
        calls("Excalidraw Whiteboard - Chromium").await;
        let sees = Arc::clone(&seen);
        describe_app(move || Browser::default().now(&sees).scene());
        assert!(app.now(&seen).locked && gives().await > 0);
        let now = app.now(&seen);
        assert_eq!((now.locked, now.tool.as_str(), now.open), (false, "v", None), "{:?}", told(&seen, 0));
        assert_eq!(gives().await, 0, "once");
    }

    /// The model works with the tool that it chose, or that the picture showed it in hand: nothing takes that away between two of its acts.
    #[test]
    fn the_lock_that_a_stop_left_goes_before_the_model_sees_the_board_and_never_between_its_acts() {
        crate::daemon::tests::stack::stays_within("lapis::the_lock_that_a_stop_left_goes_before_the_model_sees_the_board_and_never_between_its_acts", the_lock_that_a_stop_left_goes_before_the_model_sees_the_board_and_never_between_its_acts_now);
    }

    async fn the_lock_that_a_stop_left_goes_before_the_model_sees_the_board_and_never_between_its_acts_now() {
        const R: &str = "press r\n";
        const DRAG: &str = "drag 200 100 300 200\n";
        const DONE: &[&str] = &["done \"Feito.\"\n"];
        // the first key of the model lets go of what the user has chosen, and then nothing would be in the way of the lock any more
        for (name, app, stays) in [
            ("free", Browser { locked: true, ..Browser::default() }, false),
            ("chosen", Browser { locked: true, chosen: true, ..Browser::default() }, true),
            ("line", Browser { locked: true, corners: 2, ..Browser::default() }, false),
        ] {
            for (replies, mut says) in [("one", vec![&[R, DRAG][..], &[DRAG]]), ("two", vec![&[R][..], &[DRAG][..]])] {
                let name = format!("lapis-between-{name}-{replies}");
                says.push(DONE);
                let (cli, mind) = direct::tests::writes(&name, &says, false);
                let (shared, seen, task) = direct::tests::turn_of(&name, "desenha", mind).await;
                {
                    let mut st = shared.lock().await;
                    let left = Left { window: "1".into(), title: st.wm_state.windows[0].title.clone() };
                    st.open_line = (app.corners > 0).then(|| left.clone());
                    st.left_locked = Some(left);
                }
                let (sees, how) = (Arc::clone(&seen), app.clone());
                describe_app(move || how.now(&sees).scene());
                let (sees, how) = (Arc::clone(&seen), app.clone());
                EYES.set(Some(Eyes::Told(Box::new(move |sign| how.now(&sees).tells(sign)))));
                let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
                describe_screen(None);
                EYES.take();
                let now = app.now(&seen);
                let drew: Vec<&str> = now.drew.iter().map(String::as_str).filter(|tool| *tool != "l").collect();
                assert_eq!((ok, summary.as_str(), drew), (true, "Feito.", vec!["r"]), "{name}: {:?}", told(&seen, 0));
                assert_eq!((now.locked, shared.lock().await.left_locked.is_some()), (stays, stays), "{name}: {:?}", told(&seen, 0));
                assert_eq!(std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().count(), says.len(), "{name}");
            }
        }
    }

    /// With another tool the stroke would drag away what the user drew.
    #[test]
    fn without_a_sign_of_the_tool_nothing_is_drawn() {
        crate::daemon::tests::stack::stays_within("lapis::without_a_sign_of_the_tool_nothing_is_drawn", without_a_sign_of_the_tool_nothing_is_drawn_now);
    }

    async fn without_a_sign_of_the_tool_nothing_is_drawn_now() {
        let (shared, seen, mut lapis) = taken("no-sign").await;
        let mut rests = Light { tool: "v".into(), ..Light::default() }.scene();
        describe_screen(Some(rests.clone()));
        let missed = daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap_err();
        assert!(missed.nothing && missed.why.contains("Rectangle"), "{missed:?}");
        assert!(!ops(&seen).iter().any(|op| op["type"] == "pointer_button"));
        rests.title = "Planilha de custos".into();
        describe_screen(Some(rests));
        let other = daemon::as_task(&shared, async { Lapis::sees(&shared, crate::actions::refresh_scene(&shared, "test").await).await }).await;
        assert!(other.is_none(), "another app");
    }

    #[test]
    fn a_polygon_is_closed_and_a_small_curve_is_for_the_pencil() {
        crate::daemon::tests::stack::stays_within("lapis::a_polygon_is_closed_and_a_small_curve_is_for_the_pencil", a_polygon_is_closed_and_a_small_curve_is_for_the_pencil_now);
    }

    async fn a_polygon_is_closed_and_a_small_curve_is_for_the_pencil_now() {
        let (shared, seen, mut lapis) = taken("polygon").await;
        let from = ops(&seen).len();
        let points = vec![(400.0, 300.0), (500.0, 300.0), (450.0, 380.0)];
        daemon::as_task(&shared, lapis.draw(&shared, &Shape::Polygon { points, paint: BLUE }, &AREA)).await.unwrap();
        let sent = told(&seen, from);
        assert_eq!(sent[sent.len() - 4..], ["click 400.0 300.0", "click 500.0 300.0", "click 450.0 380.0", "click 400.0 300.0"]);
        let from = ops(&seen).len();
        let curve = (0..40).map(|i| f64::from(i) * std::f64::consts::TAU / 40.0).map(|a| (500.0 + 6.0 * a.cos(), 400.0 + 6.0 * a.sin())).collect();
        daemon::as_task(&shared, lapis.draw(&shared, &Shape::Polygon { points: curve, paint: BLUE }, &AREA)).await.unwrap();
        let sent = told(&seen, from);
        // The app tells first that the polygon before is closed.
        assert!(sent[0].starts_with("click 120") && sent[1..3] == ["escape", "p"] && sent.iter().filter(|what| *what == "down").count() == 1 && sent.iter().filter(|what| what.starts_with("click")).count() == 1, "{sent:?}");
    }

    #[test]
    fn a_text_is_written_only_in_a_field_and_the_field_is_closed() {
        crate::daemon::tests::stack::stays_within("lapis::a_text_is_written_only_in_a_field_and_the_field_is_closed", a_text_is_written_only_in_a_field_and_the_field_is_closed_now);
    }

    async fn a_text_is_written_only_in_a_field_and_the_field_is_closed_now() {
        let (shared, seen, mut lapis) = taken("text").await;
        let text = Shape::Text { at: (600.0, 400.0), text: "chuva".into(), color: Color::new(Hue::Black, 3), size: Size::Name };
        daemon::as_task(&shared, lapis.draw(&shared, &text, &AREA)).await.unwrap();
        let sent = told(&seen, 0);
        assert!(sent.last().unwrap() == "escape" && sent.concat().contains("type_text"), "{sent:?}");
        // no field came: its letters would each be a key
        let sees = Arc::clone(&seen);
        lapis.eyes = Eyes::Told(Box::new(move |sign| sign != Sign::Writes && Browser::default().now(&sees).tells(sign)));
        let from = ops(&seen).len();
        let missed = daemon::as_task(&shared, lapis.draw(&shared, &text, &AREA)).await.unwrap_err();
        assert!(!missed.nothing && !told(&seen, from).iter().any(|what| what.starts_with("type_text")), "{missed:?}");
    }

    /// Esc drops what draws, with all that was still to come.
    #[test]
    fn a_stop_leaves_nothing_of_a_long_drawing_to_come() {
        crate::daemon::tests::stack::stays_within("lapis::a_stop_leaves_nothing_of_a_long_drawing_to_come", a_stop_leaves_nothing_of_a_long_drawing_to_come_now);
    }

    async fn a_stop_leaves_nothing_of_a_long_drawing_to_come_now() {
        let (shared, seen, mut lapis) = taken("stop").await;
        let all = async {
            for n in 0..200 {
                lapis.draw(&shared, &box_at(300.0 + f64::from(n), BLUE), &AREA).await.unwrap();
            }
        };
        let stopped = daemon::as_task(&shared, tokio::time::timeout(Duration::from_millis(700), all)).await;
        assert!(stopped.is_err(), "it was over before");
        tokio::time::sleep(Duration::from_millis(60)).await;
        let sent = ops(&seen).len();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(ops(&seen).len(), sent);
    }

    /// Nothing goes out after a stop, not even to tidy up: the line stays open in the app, and the next drawing must not go on with it.
    #[test]
    fn a_drawing_after_a_stop_in_a_polygon_closes_what_was_left_open_first() {
        crate::daemon::tests::stack::stays_within("lapis::a_drawing_after_a_stop_in_a_polygon_closes_what_was_left_open_first", a_drawing_after_a_stop_in_a_polygon_closes_what_was_left_open_first_now);
    }

    async fn a_drawing_after_a_stop_in_a_polygon_closes_what_was_left_open_first_now() {
        let (shared, seen, mut lapis) = taken("open-line").await;
        let clicks = |from: usize| told(&seen, from).iter().filter(|what| what.starts_with("click")).count();
        let round = (0..24).map(|i| f64::from(i) * std::f64::consts::TAU / 24.0).map(|a| (500.0 + 200.0 * a.cos(), 300.0 + 200.0 * a.sin())).collect();
        let round = Shape::Polygon { points: round, paint: BLUE };
        // So that all that is chosen is chosen, and what is stopped is in the middle of its corners.
        daemon::as_task(&shared, lapis.draw(&shared, &round, &AREA)).await.unwrap();
        let before = ops(&seen).len();
        daemon::as_task(&shared, async {
            tokio::select! {
                biased;
                () = async { while clicks(before) == 0 { tokio::task::yield_now().await } } => {}
                _ = lapis.draw(&shared, &round, &AREA) => panic!("it was over before"),
            }
        })
        .await;
        drop(lapis);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let next = ops(&seen).len();
        assert!((1..24).contains(&clicks(before)), "the line is open: {}", clicks(before));
        assert!(shared.lock().await.open_line.is_some(), "the next request has to know");

        let mut lapis = Browser::default().opens(&shared, &seen).await;
        daemon::as_task(&shared, async {
            lapis.ready(&shared).await.unwrap();
            lapis.draw(&shared, &box_at(300.0, BLUE), &AREA).await.unwrap();
        })
        .await;
        let sent = told(&seen, next);
        assert_eq!(sent[..3], ["escape", "escape", "r"], "the line is closed before anything else: {sent:?}");
        assert!(Browser::default().now(&seen).locked, "the tools stay already: {sent:?}");
        assert_eq!(sent[sent.len() - 4..], ["to 300.0 300.0", "down", "to 380.0 360.0", "up"]);
    }

    /// The words are those of `linearElement` and `linearElementMulti` of the app, the second one with its keys in marks of their own.
    #[test]
    fn the_help_tells_a_line_that_is_open_from_one_that_has_not_begun() {
        let board = Board::of(&Light { tool: "l".into(), ..Light::default() }.scene()).unwrap();
        for (words, begins, waits) in [
            ("Library\nClick to start multiple points, drag for single line", true, false),
            ("Clique para iniciar vários pontos, arraste para uma única linha\nAjuda", true, false),
            ("Click on last point or press Escape or Enter to finish", false, true),
            ("Biblioteca\nClique no último ponto ou pressione Escape ou Enter para finalizar", false, true),
            ("Click on last point or press\nEscape", false, true),
            ("Library\nHelp", false, false),
        ] {
            assert_eq!((board.is_help_of_line(words), board.is_help_of_open_line(words)), (begins, waits), "{words}");
        }
    }

    #[test]
    fn points_that_are_one_place_for_the_app_are_left_out_only_when_the_way_stays() {
        let line = |points: &[(f64, f64)]| thin(points, 9.0, false);
        assert_eq!(line(&[(0.0, 0.0), (4.0, 0.0), (50.0, 0.0)]), Some(vec![(0.0, 0.0), (50.0, 0.0)]));
        assert_eq!(line(&[(0.0, 0.0), (50.0, 0.0), (50.0, 5.0)]), None, "its corner would go");
        assert_eq!(line(&[(0.0, 0.0), (3.0, 3.0)]), None);
        assert_eq!(line(&[(0.0, 0.0), (50.0, 0.0), (4.0, 1.0), (50.0, 50.0)]), None, "the app would end it at the third");
        let round: Vec<_> = (0..40).map(|i| f64::from(i) * std::f64::consts::TAU / 40.0).map(|a| (60.0 * a.cos(), 60.0 * a.sin())).collect();
        let corners = thin(&round, 10.0, true).expect("it is round still");
        assert!(corners.len() < 40 && far(corners[0], corners[corners.len() - 1]) >= 10.0, "{corners:?}");
    }

    #[test]
    fn a_dot_does_not_fit_and_a_long_thin_shape_does() {
        let of = |w, h| Shape::Ellipse { at: Rect { x: 5.0, y: 5.0, w, h }, paint: BLUE };
        assert!(!Lapis::fits(&of(5.0, 5.0), &AREA) && Lapis::fits(&of(40.0, 2.0), &AREA));
        assert!(!Lapis::fits(&of(10.0, 10.0), &Area { w: 500.0, ..AREA }), "it is the screen that counts");
    }
}
