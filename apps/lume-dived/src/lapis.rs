// SPDX-License-Identifier: GPL-3.0-or-later
//! The hands of a drawing: one simple shape at a time, by the keys and the pointer, in an app that `quadro.rs` knows. Before a stroke the
//! app has to tell that it has the tool: with another one the same stroke would drag away what the user drew. Nothing waits here for its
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
use crate::quadro::{Board, Names, Paints, Tool, named};
use crate::scene::Scene;
use crate::trace;

/// From a key of a colour to the next one: the page draws what the first one did before it hears the second.
const KEY: Duration = Duration::from_millis(40);
/// The app shows a tool or a colour within this, or it is not chosen.
const SHOWS: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 600 });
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

/// Where a line that goes corner by corner may be open still.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenLine {
    window: String,
    /// What the window was called then: a browser shows other pages in the same one.
    title: String,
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
        let Some(front) = daemon::in_front(&st.wm_state).filter(|front| front.id == open.window) else { return Ok(()) };
        if front.title != open.title && !Board::is_titled(&front.title) {
            return Ok(());
        }
        front.id.clone()
    };
    if !is_fresh {
        return Err(format!("{STAYS_OPEN} (the windows do not answer)"));
    }
    let ops = crate::actions::with_key_names(&[DiveInputOp::KeyCombo { keys: vec!["escape".into()] }]);
    direct::send_to(shared, ops, vec![window]).await.map_err(|why| format!("{STAYS_OPEN} ({why})"))?;
    shared.lock().await.open_line = None;
    Ok(())
}

/// Begins as all that surely did nothing: see `direto::surely_nothing`.
const STAYS_OPEN: &str = "não foi feito: a line of the drawing before is still open in this app, and the escape that closes it did not go out";

fn before(why: impl Into<String>) -> Missed {
    Missed { nothing: true, why: why.into() }
}

fn after(why: impl Into<String>) -> Missed {
    Missed { nothing: false, why: why.into() }
}

/// What the app is asked before anything goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sign {
    /// A button is down or checked.
    Is(Names),
    /// The colours of this button are open.
    Open(Names),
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
    /// It was us who made the tools stay.
    locked: bool,
    is_solid: bool,
    /// So many of the last things that went out to the board are shapes of this drawing: no more of them are ever taken back. Whether
    /// they came out there, the hands do not know.
    drew: usize,
    /// The shape that goes out goes corner by corner.
    by_corners: bool,
}

impl Lapis {
    /// The app in front, when `scene` shows one that is known. Nothing goes out to it yet.
    pub(crate) async fn sees(shared: &Arc<Mutex<SharedState>>, scene: Arc<Scene>) -> Option<Self> {
        Self::seen_by(shared, scene, Eyes::App).await
    }

    async fn seen_by(shared: &Arc<Mutex<SharedState>>, scene: Arc<Scene>, eyes: Eyes) -> Option<Self> {
        let board = Board::of(&scene)?;
        let window = daemon::in_front(&shared.lock().await.wm_state).filter(|w| scene.window_id.is_empty() || w.id == scene.window_id)?.id.clone();
        Some(Self { board, window, scene, eyes, tool: None, fill: None, line: None, size: None, locked: false, is_solid: false, drew: 0, by_corners: false })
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
        shared.lock().await.open_line.take_if(|open| open.window == self.window);
        self.takes(shared, Tool::Rectangle).await?;
        let (key, names) = self.board.lock;
        if !self.is(shared, Sign::Is(names)).await {
            self.keys(shared, key).await?;
            self.locked = true;
            if !self.becomes(shared, Sign::Is(names), true).await {
                return Err(before("the tools do not stay"));
            }
        }
        // The panel came with the tool.
        self.scene = crate::actions::refresh_scene(shared, "lapis").await;
        for names in self.board.plain {
            self.presses(shared, names).await?;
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
        let went = Box::pin(self.draws(shared, shape, area, &mut ready)).await;
        self.drew = match &went {
            // Excalidraw writes down every corner by itself (`scheduleCapture` as the pointer leaves one): an undo would take the last
            // corner and leave the rest, open.
            Ok(()) if self.by_corners => 0,
            Ok(()) => self.drew + 1,
            Err(missed) if missed.nothing => self.drew,
            // What the last thing on the board is now, nobody knows.
            Err(_) => 0,
        };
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
                    self.scene = crate::actions::refresh_scene(shared, "lapis").await;
                    self.presses(shared, self.board.sizes[*size as usize]).await?;
                    self.presses(shared, self.board.middle).await?;
                    self.size = Some(*size);
                }
                *ready = Some(Instant::now());
                self.send(shared, vec![click(area.screen(*middle))]).await.map_err(before)?;
                // The letters of a text that has no field are keys, and each of them does something to the board.
                if !self.becomes(shared, Sign::Writes, true).await {
                    return Err(after("no field came for the text"));
                }
                direct::write(shared, text, None).await.map_err(after)?;
                self.keys(shared, "escape").await.map_err(|missed| after(missed.why))?;
                if !self.becomes(shared, Sign::Writes, false).await {
                    return Err(after("the text stays open"));
                }
                Ok(())
            }
        }
    }

    /// So many of the last shapes can be taken back, each by one undo.
    pub(crate) fn takes_back(&self) -> usize {
        self.drew
    }

    /// One undo of the app, at most once for each shape that went out. That it went out does not tell that the app took it: when the shape was
    /// lost, this takes away the one before it. So it is only for a shape that is seen on the board.
    pub(crate) async fn undo(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        self.drew = self.drew.checked_sub(1).ok_or_else(|| before("the last thing on the board is no shape of this drawing"))?;
        self.keys(shared, "ctrl+z").await
    }

    /// Closes a text that is open, and leaves the app with the tool that harms nothing.
    pub(crate) async fn ends(&mut self, shared: &Arc<Mutex<SharedState>>) {
        if closes_what_was_left(shared).await.is_err() {
            return;
        }
        if self.is(shared, Sign::Writes).await {
            let _ = self.keys(shared, "escape").await;
            if !self.becomes(shared, Sign::Writes, false).await {
                return;
            }
        }
        // The user may have done it already, and the same key would make them stay again.
        if std::mem::take(&mut self.locked) && self.is(shared, Sign::Is(self.board.lock.1)).await {
            let _ = self.keys(shared, self.board.lock.0).await;
        }
        let _ = self.keys(shared, self.board.tool(Tool::Selection).0).await;
        self.tool = None;
    }

    // ---- what is chosen ----

    async fn chooses(&mut self, shared: &Arc<Mutex<SharedState>>, tool: Tool, paint: Option<Paint>, line: Color) -> Result<(), Missed> {
        self.takes(shared, tool).await?;
        if let Some(paint) = paint
            && self.fill != Some(paint.fill)
        {
            self.fill = None;
            self.colors(shared, Paints::Fill, paint.fill).await?;
            self.fill = Some(paint.fill);
            if !self.is_solid {
                self.scene = crate::actions::refresh_scene(shared, "lapis").await;
                self.presses(shared, self.board.solid).await?;
                self.is_solid = true;
            }
        }
        if self.line != Some(line) {
            self.line = None;
            self.colors(shared, Paints::Line, line).await?;
            self.line = Some(line);
        }
        Ok(())
    }

    async fn takes(&mut self, shared: &Arc<Mutex<SharedState>>, tool: Tool) -> Result<(), Missed> {
        let (key, names) = self.board.tool(tool);
        if self.tool != Some(tool) {
            self.tool = None;
            self.keys(shared, key).await?;
        }
        // Also when it should have it: the user may have taken another one meanwhile.
        if !self.becomes(shared, Sign::Is(names), true).await {
            self.tool = None;
            return Err(before(format!("the app does not say that it has the tool {tool:?}")));
        }
        self.tool = Some(tool);
        Ok(())
    }

    async fn colors(&mut self, shared: &Arc<Mutex<SharedState>>, paints: Paints, color: Color) -> Result<(), Missed> {
        let (key, names) = self.board.paints(paints);
        self.keys(shared, key).await?;
        if !self.becomes(shared, Sign::Open(names), true).await {
            return Err(before("the colours did not open"));
        }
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

    /// A button of the panel, unless it is down already.
    async fn presses(&mut self, shared: &Arc<Mutex<SharedState>>, names: Names) -> Result<(), Missed> {
        if self.is(shared, Sign::Is(names)).await {
            return Ok(());
        }
        let at = named(&self.scene, names).map(|e| e.rect.center()).ok_or_else(|| before(format!("{:?} is not in the panel", names[0])))?;
        self.send(shared, vec![click(at)]).await.map_err(before)?;
        if self.becomes(shared, Sign::Is(names), true).await { Ok(()) } else { Err(before(format!("{:?} did not go down", names[0]))) }
    }

    // ---- what the app says ----

    async fn is(&self, shared: &Arc<Mutex<SharedState>>, sign: Sign) -> bool {
        match &self.eyes {
            Eyes::App => {}
            #[cfg(test)]
            Eyes::Told(tells) => return tells(sign),
        }
        let client = shared.lock().await.scene_client.clone();
        match sign {
            Sign::Is(names) | Sign::Open(names) => match named(&self.scene, names) {
                Some(element) if matches!(sign, Sign::Is(_)) => client.is_down(element).await == Some(true),
                Some(element) => client.is_open(element).await == Some(true),
                None => false,
            },
            Sign::Writes => crate::actions::refresh_scene(shared, "lapis").await.focused_field().is_some(),
        }
    }

    async fn becomes(&self, shared: &Arc<Mutex<SharedState>>, sign: Sign, wanted: bool) -> bool {
        let by = Instant::now() + SHOWS;
        loop {
            if self.is(shared, sign).await == wanted {
                return true;
            }
            if Instant::now() >= by {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
    }

    // ---- what goes out ----

    /// To the window of the drawing and to no other, whatever is in front by now.
    async fn send(&self, shared: &Arc<Mutex<SharedState>>, ops: Vec<DiveInputOp>) -> Result<(), String> {
        direct::send_to(shared, ops, vec![self.window.clone()]).await.map(drop)
    }

    async fn keys(&self, shared: &Arc<Mutex<SharedState>>, keys: &str) -> Result<(), Missed> {
        let keys = keys.split('+').map(String::from).collect();
        self.send(shared, crate::actions::with_key_names(&[DiveInputOp::KeyCombo { keys }])).await.map_err(before)
    }

    async fn strokes(&self, shared: &Arc<Mutex<SharedState>>, points: &[(f64, f64)], pace: Pace) -> Result<(), Missed> {
        let began = Instant::now();
        let (went, elsewhere) = daemon::drag_direct(shared, points, None, &self.window, pace).await;
        trace::emit("input.sent", json!({ "backend": "direct", "ops": [{ "type": "drag", "points": points }], "ms": began.elapsed().as_millis() as u64, "error": went.as_ref().err() }));
        went.map_err(|why| Missed { nothing: elsewhere, why })
    }

    /// One click for each corner, and the last one on `closes`, or a key that ends the line.
    async fn clicks(&mut self, shared: &Arc<Mutex<SharedState>>, corners: &[(f64, f64)], closes: Option<(f64, f64)>) -> Result<(), Missed> {
        self.by_corners = true;
        {
            let mut st = shared.lock().await;
            let title = st.wm_state.windows.iter().find(|w| w.id == self.window).map(|w| w.title.clone()).unwrap_or_default();
            st.open_line = Some(OpenLine { window: self.window.clone(), title });
        }
        let all: Vec<DiveInputOp> = corners.iter().chain(closes.iter()).map(|at| click(*at)).collect();
        for (i, some) in all.chunks(TOGETHER).enumerate() {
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
    use crate::actions::tests::describe_screen;

    /// Excalidraw as far as the hands know it: what it is after the inputs that a fake lume-comp saw.
    fn board(seen: &Shut<Vec<Value>>, sign: Sign) -> bool {
        let (mut tool, mut lock, mut open, mut writes, mut down) = ("v".to_string(), false, None::<&str>, false, vec![]);
        for op in ops(seen) {
            if op["type"] == "pointer_click" {
                writes = tool == "t" && op["x"].as_f64().unwrap() > 250.0;
                down.push(op["y"].as_f64().unwrap());
            } else if op["type"] == "key_combo" {
                let keys: Vec<String> = op["keys"].as_array().unwrap().iter().map(|key| key.as_str().unwrap().to_lowercase()).collect();
                match (keys.join("+").as_str(), open) {
                    ("escape", _) => (open, writes) = (None, false),
                    (_, Some(_)) => {}
                    ("g", _) => open = Some("Background"),
                    ("s", _) => open = Some("Stroke"),
                    ("q", _) => lock = !lock,
                    (key, _) if key.len() == 1 => tool = key.into(),
                    _ => {}
                }
            }
        }
        match sign {
            Sign::Is(["Keep selected tool active after drawing", ..]) => lock,
            Sign::Is(names) => {
                let of = [("Rectangle", "r"), ("Ellipse", "o"), ("Arrow", "a"), ("Line", "l"), ("Draw", "p"), ("Text", "t")];
                of.iter().find(|(name, _)| *name == names[0]).map_or_else(|| BUTTONS.iter().position(|name| *name == names[0]).is_some_and(|i| down.contains(&place(i).1)), |(_, key)| tool == *key)
            }
            Sign::Open(names) => open == Some(names[0]),
            Sign::Writes => writes,
        }
    }

    const BUTTONS: [&str; 17] = [
        "Rectangle", "Ellipse", "Arrow", "Line", "Draw", "Text", "Selection", "Keep selected tool active after drawing", "Background", "Stroke", "Architect", "Sharp", "Solid", "Center", "Medium", "Large", "Zoom in",
    ];

    /// The middle of a button.
    fn place(i: usize) -> (f64, f64) {
        (120.0, 110.0 + 20.0 * i as f64)
    }

    fn ops(seen: &Shut<Vec<Value>>) -> Vec<Value> {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).collect()
    }

    fn shows(title: &str) {
        let mut scene = Scene::empty(1, None, "");
        scene.title = title.into();
        scene.elements = BUTTONS.iter().enumerate().map(|(i, name)| crate::scene::tests::element(&format!("{name} — X"), place(i).0 - 20.0, place(i).1 - 10.0, false)).collect();
        describe_screen(Some(scene));
    }

    async fn taken(name: &str) -> (Arc<Mutex<SharedState>>, Arc<Shut<Vec<Value>>>, Lapis) {
        let (sock, seen) = daemon::tests::fake_comp(&format!("lapis-{name}"), "ok");
        let shared = daemon::tests::acting(&sock);
        shows("Sem título - Excalidraw");
        let sees = Arc::clone(&seen);
        let mut lapis = daemon::as_task(&shared, async {
            let scene = crate::actions::refresh_scene(&shared, "test").await;
            Lapis::seen_by(&shared, scene, Eyes::Told(Box::new(move |sign| board(&sees, sign)))).await.expect("it is known")
        })
        .await;
        assert!(ops(&seen).is_empty(), "to know the app takes no input");
        daemon::as_task(&shared, lapis.ready(&shared)).await.unwrap();
        (shared, seen, lapis)
    }

    /// How often the hands change the tool and the colours. On a screen of 1920x1200, as the board is free there.
    #[test]
    fn counts_the_changes_of_a_scene() {
        use lume_dive_lines::figuras;
        const FREE: Area = Area { x: 230.0, y: 150.0, w: 1670.0, h: 980.0 };
        let high = FREE.height();
        let (one_place, shortest) = (9.0, 21.0);
        let tool = |shape: &Shape| {
            let at = |points: &[Point]| points.iter().map(|point| FREE.screen(*point)).collect::<Vec<_>>();
            match shape {
                Shape::Ellipse { .. } => 'o',
                Shape::Rectangle { .. } => 'r',
                Shape::Polygon { points, .. } => if thin(&at(points), one_place, true).is_some_and(|corners| corners.len() > 2) { 'l' } else { 'p' },
                Shape::Line { points, smooth, .. } => {
                    let whole = at(points);
                    let long = whole.windows(2).map(|two| far(two[0], two[1])).sum::<f64>();
                    if thin(&whole, one_place, false).filter(|_| !smooth && long >= shortest).is_some() { 'l' } else { 'p' }
                }
                Shape::Arrow { .. } => 'a',
                Shape::Text { .. } => 't',
            }
        };
        let count = |name: &str, shapes: Vec<Shape>| {
            let all = shapes.len();
            let shapes: Vec<Shape> = shapes.into_iter().filter(|shape| Lapis::fits(shape, &FREE)).collect();
            let tools: String = shapes.iter().map(tool).collect();
            let turns: Vec<(char, char)> = std::iter::once('r').chain(tools.chars()).zip(tools.chars()).filter(|(a, b)| a != b).collect();
            let alike = turns.iter().filter(|turn| [('r', 'l'), ('l', 'r')].contains(turn)).count();
            let (mut fill, mut line, mut fills, mut lines) = (None, None, 0, 0);
            for shape in &shapes {
                let (new_fill, new_line) = match shape {
                    Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } => (Some(paint.fill), paint.line),
                    Shape::Line { color, .. } | Shape::Arrow { color, .. } | Shape::Text { color, .. } => (None, *color),
                };
                if new_fill.is_some() && new_fill != fill {
                    (fill, fills) = (new_fill, fills + 1);
                }
                if Some(new_line) != line {
                    (line, lines) = (Some(new_line), lines + 1);
                }
            }
            println!("COUNT {name}: {all} shapes, {} drawn, {} tools changed ({alike} between r and l), {fills} fills, {lines} lines: {tools}", shapes.len(), turns.len());
            (shapes.len(), turns.len(), fills + lines)
        };
        let color = |name: &str| Color::read(name).unwrap();
        let y = |part: f64| (high * part).round();
        let (tree, house, man) = (y(0.42), y(0.4), y(0.24));
        let mut scene = vec![Shape::Text { at: (500.0, 20.0), text: "Casa no campo".into(), color: color("black"), size: Size::Title }];
        for (name, x, top, w, h, one, other) in [
            ("colina", 0.0, y(0.62), 1000.0, high - y(0.62), "green3", None),
            ("sol", 830.0, y(0.1), 110.0, 110.0, "yellow4", None),
            ("nuvem", 80.0, y(0.12), 190.0, 112.0, "gray3", None),
            ("nuvem", 640.0, y(0.16), 150.0, 88.0, "gray3", None),
            ("arvore", 120.0, y(0.4), (tree * 0.8).round(), tree, "green4", None),
            ("casa", 400.0, y(0.42), (house * 1.1).round(), house, "orange3", Some("red5")),
            ("pessoa", 700.0, y(0.62), (man * 0.42).round(), man, "blue4", None),
            ("flor", 820.0, y(0.8), 40.0, 66.0, "pink3", None),
        ] {
            scene.extend(figuras::figure(name, Rect { x, y: top, w, h }, color(one), other.map(color)).unwrap_or_else(|| panic!("{name}")));
        }
        count("scene of D17", scene);
        let mut sums: Vec<_> = figuras::names().iter().map(|name| count(name, figuras::figure(name, Rect { x: 300.0, y: 100.0, w: 260.0, h: 260.0 }, color("red4"), None).unwrap())).collect();
        sums.sort_by_key(|sum| sum.1);
        let all = sums.iter().fold((0, 0, 0), |all, one| (all.0 + one.0, all.1 + one.1, all.2 + one.2));
        println!("COUNT all {} figures: {all:?} (shapes, tools, colours); tools in the middle one {}, in the most {}", sums.len(), sums[sums.len() / 2].1, sums[sums.len() - 1].1);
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

    #[tokio::test]
    async fn a_colour_and_a_tool_are_chosen_once_and_a_form_goes_through_its_two_points() {
        let (shared, seen, mut lapis) = taken("once").await;
        let from = ops(&seen).len();
        daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap();
        let first = told(&seen, from);
        let stroke = ["to 300.0 300.0", "down", "to 380.0 360.0", "up"];
        assert_eq!(first[first.len() - 4..], stroke, "{first:?}");
        assert!(first.windows(2).any(|two| two[0] == "g" && two[1] == "s") && first.iter().filter(|key| key.starts_with("shift")).count() == 2, "{first:?}");
        let from = ops(&seen).len();
        daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap();
        assert_eq!(told(&seen, from), stroke, "all of it is chosen already");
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
        st.open_line = Some(OpenLine { window: window.into(), title });
    }

    /// The board is not empty after a stop, so the next request draws with the lines of the model and never makes the app ready.
    #[tokio::test]
    async fn the_first_act_after_a_stop_closes_the_line_once_and_only_in_its_window() {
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

    /// The escape would close something of the user there, and the line would count as closed.
    #[tokio::test]
    async fn another_page_of_the_same_window_gets_no_escape_and_the_line_is_still_known() {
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

    #[tokio::test]
    async fn nothing_is_drawn_while_the_line_before_does_not_close() {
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
    #[tokio::test]
    async fn a_shape_by_corners_is_not_taken_back_and_neither_is_what_is_under_it() {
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
    #[tokio::test]
    async fn no_shape_scrolls_zooms_or_moves_the_board() {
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

    #[tokio::test]
    async fn the_lock_is_taken_off_once_and_only_when_it_is_ours() {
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
        let sees = Arc::clone(&seen);
        lapis.eyes = Eyes::Told(Box::new(move |sign| !matches!(sign, Sign::Is(["Keep selected tool active after drawing", ..])) && board(&sees, sign)));
        daemon::as_task(&shared, lapis.ends(&shared)).await;
        assert_eq!(locks(&seen), 1);
    }

    /// With another tool the stroke would drag away what the user drew.
    #[tokio::test]
    async fn without_a_sign_of_the_tool_nothing_is_drawn() {
        let (shared, seen, mut lapis) = taken("no-sign").await;
        lapis.eyes = Eyes::Told(Box::new(|_| false));
        let missed = daemon::as_task(&shared, lapis.draw(&shared, &box_at(300.0, BLUE), &AREA)).await.unwrap_err();
        assert!(missed.nothing && missed.why.contains("Rectangle"), "{missed:?}");
        assert!(!ops(&seen).iter().any(|op| op["type"] == "pointer_button"));
        shows("Planilha de custos");
        let other = daemon::as_task(&shared, async { Lapis::sees(&shared, crate::actions::refresh_scene(&shared, "test").await).await }).await;
        assert!(other.is_none(), "another app");
    }

    #[tokio::test]
    async fn a_polygon_is_closed_and_a_small_curve_is_for_the_pencil() {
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
        assert!(sent[0] == "p" && sent.iter().filter(|what| *what == "down").count() == 1 && !sent.iter().any(|what| what.starts_with("click")), "{sent:?}");
    }

    #[tokio::test]
    async fn a_text_is_written_only_in_a_field_and_the_field_is_closed() {
        let (shared, seen, mut lapis) = taken("text").await;
        let text = Shape::Text { at: (600.0, 400.0), text: "chuva".into(), color: Color::new(Hue::Black, 3), size: Size::Name };
        daemon::as_task(&shared, lapis.draw(&shared, &text, &AREA)).await.unwrap();
        let sent = told(&seen, 0);
        assert!(sent.last().unwrap() == "escape" && sent.concat().contains("type_text"), "{sent:?}");
        // no field came: its letters would each be a key
        let sees = Arc::clone(&seen);
        lapis.eyes = Eyes::Told(Box::new(move |sign| sign != Sign::Writes && board(&sees, sign)));
        let from = ops(&seen).len();
        let missed = daemon::as_task(&shared, lapis.draw(&shared, &text, &AREA)).await.unwrap_err();
        assert!(!missed.nothing && !told(&seen, from).iter().any(|what| what.starts_with("type_text")), "{missed:?}");
    }

    /// Esc drops what draws, with all that was still to come.
    #[tokio::test]
    async fn a_stop_leaves_nothing_of_a_long_drawing_to_come() {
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
    #[tokio::test]
    async fn a_drawing_after_a_stop_in_a_polygon_closes_what_was_left_open_first() {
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

        let sees = Arc::clone(&seen);
        daemon::as_task(&shared, async {
            let scene = crate::actions::refresh_scene(&shared, "test").await;
            let mut lapis = Lapis::seen_by(&shared, scene, Eyes::Told(Box::new(move |sign| board(&sees, sign)))).await.expect("it is known");
            lapis.ready(&shared).await.unwrap();
            lapis.draw(&shared, &box_at(300.0, BLUE), &AREA).await.unwrap();
        })
        .await;
        let sent = told(&seen, next);
        assert_eq!(sent[..2], ["escape", "r"], "the line is closed before anything else: {sent:?}");
        assert_eq!(sent.iter().filter(|what| *what == "q").count(), 0, "the tools stay already: {sent:?}");
        assert_eq!(sent[sent.len() - 4..], ["to 300.0 300.0", "down", "to 380.0 360.0", "up"]);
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
