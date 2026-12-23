// SPDX-License-Identifier: GPL-3.0-or-later
//! A diagram on its way into Excalidraw, and the proof that it got there.
//!
//! [`paste`] writes what the clipboard takes: a sketch of each element, from which Excalidraw itself
//! measures the texts and ties the arrows. That format has a name of its own and is the same in 0.18.1
//! and in the versions of May and December 2026; how an arrow is tied is not, and here nobody has to know.
//!
//! [`Drawing`] is what Ctrl+A and Ctrl+C give back. Nothing is "done" before [`compare`] found every shape,
//! text and arrow in it, tied to the right shapes, and all that was there before as it was. What is pasted
//! gets new ids, so it is known by what it says and where it is.

use std::collections::BTreeMap;
use std::time::Duration;

use lume_wm::DiveInputOp;
use serde_json::{Value, json};

use crate::clipboard::{Borrowed, Program, Unkept, WhyNot, in_a_hurry};
use crate::diagram::{FONT, Form, Placed, Shape};

/// How far an arrow stays from the shape it is tied to, as when it is drawn by hand.
const APART: f64 = 5.0;
/// Places closer than this are the same.
const NEAR: f64 = 1.5;
/// Between what was there and what is new.
const ROOM: f64 = 100.0;

const fn kind_of(form: Form) -> &'static str {
    match form {
        Form::Box => "rectangle",
        Form::Diamond => "diamond",
        Form::Ellipse => "ellipse",
    }
}

/// The text to paste. One line, for Excalidraw looks for a table in a text of more lines.
pub(crate) fn paste(placed: &Placed) -> String {
    // the lines first, so the boxes are over them
    let lines = placed.lines.iter().map(|(x, from, to)| {
        json!({ "type": "line", "x": x, "y": from, "width": 0, "height": to - from, "points": [[0, 0], [0, to - from]], "strokeStyle": "dashed" })
    });
    let shapes = placed.shapes.iter().enumerate().map(|(at, shape)| {
        let mut element = json!({ "type": kind_of(shape.form), "id": format!("s{at}"), "x": shape.x, "y": shape.y, "width": shape.w, "height": shape.h });
        if !shape.text.is_empty() {
            element["label"] = json!({ "text": shape.text });
        }
        element
    });
    let arrows = placed.arrows.iter().enumerate().map(|(at, arrow)| {
        let mut points = arrow.points.clone();
        let last = points.len() - 1;
        points[0] = nearer(points[0], points[1]);
        points[last] = nearer(points[last], points[last - 1]);
        let (x, y) = points[0];
        let points: Vec<[f64; 2]> = points.iter().map(|p| [p.0 - x, p.1 - y]).collect();
        let mut element = json!({
            "type": "arrow", "id": format!("a{at}"), "x": x, "y": y, "points": points,
            "start": { "id": format!("s{}", arrow.from) }, "end": { "id": format!("s{}", arrow.to) },
            "endArrowhead": arrow.head.then_some("arrow"),
        });
        if !arrow.text.is_empty() {
            element["label"] = json!({ "text": arrow.text });
        }
        element
    });
    let elements: Vec<Value> = lines.chain(shapes).chain(arrows).collect();
    json!({ "type": "excalidraw-api/clipboard", "elements": elements }).to_string()
}

/// `from`, a bit on the way to `to`.
fn nearer(from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    let far = (to.0 - from.0).hypot(to.1 - from.1);
    if far <= 3.0 * APART {
        return from;
    }
    (from.0 + (to.0 - from.0) * APART / far, from.1 + (to.1 - from.1) * APART / far)
}

/// What there is on the canvas, as Excalidraw copies it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Drawing {
    elements: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Done,
    /// Nothing is new.
    Nothing,
    /// The diagram went over what was there: how far the canvas has to go, in its own measure, for the next try.
    Over { right: f64, down: f64 },
    /// What is wrong. `ours` says that nothing but our own elements is new, so Ctrl+Z takes back only that.
    Wrong { why: String, ours: bool },
}

impl Drawing {
    /// `None` for any other text: the copy did not happen, or somebody else copied.
    pub(crate) fn read(copied: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(copied).ok()?;
        if v["type"] != "excalidraw/clipboard" {
            return None;
        }
        let alive = v["elements"].as_array()?.iter().filter(|e| e["isDeleted"] != json!(true));
        let elements = alive.map(|e| Some((e["id"].as_str()?.to_string(), e.clone()))).collect::<Option<BTreeMap<_, _>>>()?;
        Some(Self { elements })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// The text of a shape or an arrow, as it was written and not as it was broken into lines.
    fn text_in(&self, id: &str) -> &str {
        let mut texts = self.elements.values().filter(|e| e["type"] == "text" && e["containerId"] == json!(id));
        texts.next().map_or("", |e| e["originalText"].as_str().or(e["text"].as_str()).unwrap_or_default())
    }

    /// The first element of `before` that is gone or is not as it was. What changes by itself does not count.
    fn changed_since(&self, before: &Self) -> Option<String> {
        const BY_ITSELF: [&str; 5] = ["version", "versionNonce", "updated", "index", "seed"];
        let bare = |e: &Value| {
            let mut e = e.as_object().cloned().unwrap_or_default();
            BY_ITSELF.iter().for_each(|key| drop(e.remove(*key)));
            // no arrow at all is written in two ways
            if e.get("boundElements").is_some_and(|all| all.as_array().is_none_or(Vec::is_empty)) {
                e.remove("boundElements");
            }
            e
        };
        before.elements.iter().find(|(id, old)| self.elements.get(*id).is_none_or(|now| bare(now) != bare(old))).map(|(id, old)| {
            let text = old["originalText"].as_str().unwrap_or_else(|| before.text_in(id));
            format!("{} {text:?} is not as it was", old["type"].as_str().unwrap_or("something"))
        })
    }

    /// Left, top, right and bottom of all of `ids`.
    fn bounds<'a>(&self, ids: impl Iterator<Item = &'a String>) -> Option<[f64; 4]> {
        let number = |e: &Value, key: &str| e[key].as_f64().unwrap_or_default();
        ids.filter_map(|id| self.elements.get(id)).fold(None, |all, e| {
            let (mut left, mut top) = (number(e, "x"), number(e, "y"));
            let (mut right, mut bottom) = (left + number(e, "width"), top + number(e, "height"));
            // an arrow may go to the left of where it starts
            for point in e["points"].as_array().into_iter().flatten() {
                let (x, y) = (number(e, "x") + point[0].as_f64().unwrap_or_default(), number(e, "y") + point[1].as_f64().unwrap_or_default());
                (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x), bottom.max(y));
            }
            Some(all.map_or([left, top, right, bottom], |b: [f64; 4]| [b[0].min(left), b[1].min(top), b[2].max(right), b[3].max(bottom)]))
        })
    }
}

/// Whether `after` is `before` and the diagram, no more and no less.
pub(crate) fn compare(before: &Drawing, after: &Drawing, placed: &Placed) -> Outcome {
    let new: Vec<&String> = after.elements.keys().filter(|id| !before.elements.contains_key(*id)).collect();
    if let Some(why) = after.changed_since(before) {
        return Outcome::Wrong { why, ours: false };
    }
    if new.is_empty() {
        return Outcome::Nothing;
    }
    let of = |id: &&String, kinds: &[&str]| after.elements[*id]["type"].as_str().is_some_and(|kind| kinds.contains(&kind));
    let pick = |kinds: &[&str]| -> Vec<&String> { new.iter().copied().filter(|id| of(id, kinds)).collect() };
    let (mut shapes, mut arrows) = (pick(&["rectangle", "diamond", "ellipse"]), pick(&["arrow"]));
    let (lines, texts) = (pick(&["line"]), pick(&["text"]));

    // Only what we could have pasted may be taken back.
    let said = |text: &str| placed.shapes.iter().map(|s| &s.text).chain(placed.arrows.iter().map(|a| &a.text)).any(|ours| same(ours, text));
    let ours = shapes.len() + arrows.len() + lines.len() + texts.len() == new.len()
        && shapes.len() <= placed.shapes.len()
        && arrows.len() <= placed.arrows.len()
        && lines.len() <= placed.lines.len()
        && texts.iter().all(|id| said(after.elements[*id]["originalText"].as_str().unwrap_or_default()));
    let wrong = |why: String| Outcome::Wrong { why, ours };

    let number = |id: &String, key: &str| after.elements[id][key].as_f64().unwrap_or(f64::NAN);
    let corner = |all: &[&String], key: &str| all.iter().map(|id| number(id, key)).fold(f64::MAX, f64::min);
    let least = |of: fn(&Shape) -> f64| placed.shapes.iter().map(of).fold(f64::MAX, f64::min);
    let (right, down) = (corner(&shapes, "x") - least(|s| s.x), corner(&shapes, "y") - least(|s| s.y));
    let mut found: Vec<&String> = Vec::new();
    for shape in &placed.shapes {
        let place = shapes.iter().position(|id| {
            let near = |key: &str, want: f64| (number(id, key) - want).abs() <= NEAR;
            of(id, &[kind_of(shape.form)])
                && same(after.text_in(id), &shape.text)
                && near("x", shape.x + right)
                && near("y", shape.y + down)
                && near("width", shape.w)
                && near("height", shape.h)
        });
        let Some(place) = place else { return wrong(format!("the shape {:?} is not there as it should be", shape.text)) };
        found.push(shapes.remove(place));
    }
    for arrow in &placed.arrows {
        let place = arrows.iter().position(|id| {
            let e = &after.elements[*id];
            e["startBinding"]["elementId"] == json!(found[arrow.from])
                && e["endBinding"]["elementId"] == json!(found[arrow.to])
                && e["startArrowhead"].is_null()
                && e["endArrowhead"].is_null() != arrow.head
                && same(after.text_in(id), &arrow.text)
        });
        let Some(place) = place else {
            let (from, to) = (&placed.shapes[arrow.from], &placed.shapes[arrow.to]);
            return wrong(format!("no arrow {:?} is tied from shape {} to shape {}", arrow.text, from.node + 1, to.node + 1));
        };
        arrows.remove(place);
    }
    let written = placed.shapes.iter().map(|s| &s.text).chain(placed.arrows.iter().map(|a| &a.text)).filter(|text| !text.is_empty()).count();
    if !shapes.is_empty() || !arrows.is_empty() || lines.len() != placed.lines.len() || texts.len() != written || !ours {
        return wrong("there is more or less on the canvas than was asked for".into());
    }

    let (Some(old), Some(now)) = (before.bounds(before.elements.keys()), after.bounds(new.into_iter())) else { return Outcome::Done };
    let clear = now[0] >= old[2] || now[2] <= old[0] || now[1] >= old[3] || now[3] <= old[1];
    if clear { Outcome::Done } else { Outcome::Over { right: old[2] + ROOM - now[0], down: old[1] - now[1] } }
}

/// Excalidraw takes the spaces of the ends away, and nothing else.
fn same(a: &str, b: &str) -> bool {
    a.trim() == b.trim()
}

// ---- on the screen

/// How the keys and the pointer get to the window of the drawing. Whoever has it has checked that window
/// and asks the brake before each one; an error, a stop among them, ends it all.
pub(crate) trait Hands {
    /// All of `ops` in one request: when it ends the pointer goes back to where the user has it.
    async fn send(&mut self, ops: Vec<DiveInputOp>) -> Result<(), String>;
    /// Where a key would go now.
    async fn focus(&mut self) -> Result<Focus, String>;
}

pub(crate) enum Focus {
    /// On the canvas, with no text of it being written.
    Canvas,
    /// On nothing in the page of the drawing, so that a click on the canvas takes it from nobody.
    Nowhere,
    /// On a text being written, another field or another tab, or it is not known.
    Elsewhere,
}

/// All the Dive ever presses to draw. The model has none of them: it gives the diagram.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    All,
    Copy,
    Paste,
    Undo,
    Redo,
    /// Brings what is selected into view, at 100% or less. It is in no undo and changes no drawing.
    Show,
}

impl Key {
    const EVERY: [Self; 6] = [Self::All, Self::Copy, Self::Paste, Self::Undo, Self::Redo, Self::Show];

    const fn chord(self) -> &'static [&'static str] {
        match self {
            Self::All => &["ctrl", "a"],
            Self::Copy => &["ctrl", "c"],
            Self::Paste => &["ctrl", "v"],
            Self::Undo => &["ctrl", "z"],
            Self::Redo => &["ctrl", "shift", "z"],
            Self::Show => &["shift", "2"],
        }
    }
}

/// The only way out for a key of the drawing: one of these, with the canvas seen in focus right before it.
async fn press<H: Hands>(hands: &mut H, key: Key) -> Result<(), String> {
    press_at(hands, None, key).await
}

/// The same with the pointer at `place` while the key goes down.
async fn press_at<H: Hands>(hands: &mut H, place: Option<(f64, f64)>, key: Key) -> Result<(), String> {
    match hands.focus().await? {
        Focus::Canvas => {
            let key = DiveInputOp::KeyCombo { keys: key.chord().iter().map(ToString::to_string).collect() };
            hands.send(place.map(|(x, y)| DiveInputOp::PointerMoveAbs { x, y }).into_iter().chain([key]).collect()).await
        }
        Focus::Nowhere | Focus::Elsewhere => Err("the canvas of Excalidraw is not what has the focus, so no more keys were sent".into()),
    }
}

/// Whether `op` is something the drawing sends. Whoever puts the hands to work refuses the rest.
pub(crate) fn may_send(op: &DiveInputOp) -> bool {
    match op {
        DiveInputOp::KeyCombo { keys } => Key::EVERY.iter().any(|key| key.chord() == keys.as_slice()),
        DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => true,
        DiveInputOp::PointerClick { button, count, .. } => *button == lume_wm::DiveMouseButton::Left && *count == 1,
        _ => false,
    }
}

/// The clipboard, given back when it is dropped.
pub(crate) trait Board {
    /// Puts `text` there for the program of the drawing. When this returns it is there.
    async fn offer(&mut self, text: &str) -> Result<(), String>;
    /// Ctrl+V goes out next.
    async fn pressing(&mut self) -> Result<(), String>;
    async fn was_read(&mut self, within: Duration) -> bool;
    fn expect(&self, is: fn(&str) -> bool, within: Duration) -> impl Future<Output = Option<String>> + Send;
    /// Whether a copy that came is ours: `proven` by what is in it, or because it came before.
    fn is_ours(&self, copied: &str, proven: bool) -> bool;
}

/// The clipboard, lent for the program of one window.
pub(crate) struct Lent {
    pub(crate) borrowed: Borrowed,
    pub(crate) to: Program,
}

fn words(why: WhyNot) -> String {
    match why {
        WhyNot::UserCopied => "something else was copied, or the clipboard was emptied, meanwhile".into(),
        WhyNot::Secret => "there is a password on the clipboard".into(),
        WhyNot::ConnectUnsafe => "Lume Connect could send the clipboard to the phone".into(),
        WhyNot::CannotKeep(Unkept::TooBig) => "what is on the clipboard is too big to be kept".into(),
        WhyNot::CannotKeep(Unkept::Other(why)) | WhyNot::Stopped(why) | WhyNot::Failed(why) => why,
    }
}

impl Board for Lent {
    async fn offer(&mut self, text: &str) -> Result<(), String> {
        self.borrowed.offer(text, self.to).await.map_err(words)
    }

    async fn pressing(&mut self) -> Result<(), String> {
        self.borrowed.pressing().await.map_err(words)
    }

    async fn was_read(&mut self, within: Duration) -> bool {
        self.borrowed.was_read(within).await
    }

    fn expect(&self, is: fn(&str) -> bool, within: Duration) -> impl Future<Output = Option<String>> + Send {
        self.borrowed.expect(is, within)
    }

    fn is_ours(&self, copied: &str, proven: bool) -> bool {
        self.borrowed.is_ours(copied, proven)
    }
}

fn patience() -> Duration {
    Duration::from_millis(if in_a_hurry() { 40 } else { 1500 })
}

/// Excalidraw draws what was pasted a moment after it read it.
fn moment() -> Duration {
    Duration::from_millis(if in_a_hurry() { 2 } else { 150 })
}

const LOOKS: usize = 6;
const TRIES: usize = 4;
/// One may be of the user, and then the same has to come twice.
const ANSWERS: usize = 3;
/// How long a scene that may be of the user stays there before the next is asked for, so that a history reads it.
/// The phone sends what stays for 150 ms, and most of these are ours.
fn seen_by_all() -> Duration {
    Duration::from_millis(if in_a_hurry() { 2 } else { 100 })
}
/// No new try starts after this long. One that started ends, or something half done would stay there.
const LONGEST: Duration = Duration::from_secs(12);

/// What a drawing that failed left on the canvas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Left {
    /// Nothing was pasted.
    Nothing,
    /// It was pasted, taken back, and seen to be gone.
    TakenBack,
    /// It was pasted, and may be there.
    Unknown,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Failed {
    pub(crate) why: String,
    pub(crate) left: Left,
}

/// Where the diagram is, once it is there as it should be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shown {
    InView,
    /// All of it is in view, with letters smaller than [`READS`]: to be said, with the advice to come closer.
    TooSmall,
    /// The key that brings it into view did not go out: it may be off the screen, and that is to be said.
    MaybeNot,
}

/// The window of the drawing, as the compositor has it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct View {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

/// The smallest letter that is read without effort, in pixels of the window.
const READS: f64 = 12.0;
/// What the panel at the left and the margins take of the width of the page, and the tools at the top of its
/// height. A list of shapes that is open at the right takes more, and is not known here.
const BESIDE: f64 = 247.0;
const ABOVE: f64 = 96.0;
/// The bars of the browser, at most: a page that has the whole window shows the same or bigger.
const BARS: f64 = 130.0;

impl View {
    /// Where the canvas has nothing before it. The middle is no such place: an empty canvas has a menu there, and
    /// Excalidraw pastes nothing while the pointer is on a button.
    fn free(self) -> (f64, f64) {
        (self.x + self.w * 2.0 / 3.0, self.y + self.h / 3.0)
    }

    /// How big the letters are once all of `bounds` was brought into view: Excalidraw goes in steps of 10%, always
    /// down, and never over 100%.
    fn letters(self, [left, top, right, bottom]: [f64; 4]) -> f64 {
        let fits = ((self.w - BESIDE) / (right - left)).min((self.h - BARS - ABOVE) / (bottom - top)).clamp(0.1, 1.0);
        (fits * 10.0).floor() / 10.0 * FONT
    }
}

/// Puts `placed` on the canvas, and returns once it is there as it should be and in view.
pub(crate) async fn draw<H: Hands, B: Board>(hands: &mut H, board: &mut B, view: View, placed: &Placed) -> Result<Shown, Failed> {
    let mut left = Left::Nothing;
    drawing(hands, board, view, placed, &mut left).await.map_err(|why| Failed { why, left })
}

async fn drawing<H: Hands, B: Board>(hands: &mut H, board: &mut B, view: View, placed: &Placed, left: &mut Left) -> Result<Shown, String> {
    let started = tokio::time::Instant::now();
    let over = view.free();
    if matches!(hands.focus().await?, Focus::Nowhere) {
        hands.send(vec![DiveInputOp::PointerClick { x: Some(over.0), y: Some(over.1), button: lume_wm::DiveMouseButton::Left, count: 1 }]).await?;
    }
    let before = look(hands, board, Drawing::is_empty).await?.ok_or("Excalidraw did not hand out its drawing, so nothing was drawn")?;
    let (mut asked, mut missing) = ((0.0, 0.0), None::<(f64, f64)>);
    for _ in 0..TRIES {
        if started.elapsed() > LONGEST {
            return Err("it took too long to find free room on the canvas for the diagram".into());
        }
        board.offer(&paste(placed)).await?;
        board.pressing().await?;
        // From here on it may be there, even when the hands say that the key did not go out.
        *left = Left::Unknown;
        // Excalidraw pastes where it saw the pointer last. The browser may see it here, or already back where the
        // user has it, so where that is counts for nothing below.
        press_at(hands, Some(over), Key::Paste).await?;
        board.was_read(patience()).await;
        let (after, outcome, selected) = settled(hands, board, &before, placed).await?;
        match outcome {
            Outcome::Done => {
                // It is there and right, so a stop or a lost focus now takes nothing from that.
                if !selected || press(hands, Key::Show).await.is_err() {
                    return Ok(Shown::MaybeNot);
                }
                let ours = after.bounds(after.elements.keys().filter(|id| !before.elements.contains_key(*id)));
                return Ok(if ours.is_none_or(|ours| view.letters(ours) < READS) { Shown::TooSmall } else { Shown::InView });
            }
            // The pointer was over a panel, seen by the browser where the user has it.
            Outcome::Nothing => {}
            Outcome::Wrong { why, ours: false } => return Err(format!("{why}. Nothing was taken back, for the drawing is not only ours")),
            Outcome::Wrong { why, ours: true } => {
                take_back(hands, board, &before, &after).await?;
                *left = Left::TakenBack;
                return Err(format!("{why}. It was taken back"));
            }
            Outcome::Over { right, down } => {
                take_back(hands, board, &before, &after).await?;
                *left = Left::TakenBack;
                // The first time the canvas is taken to be at 100%; how far it went then tells the rest.
                let scale = |asked: f64, missing: Option<f64>, now: f64| {
                    let went = missing.map_or(0.0, |missing| missing - now);
                    if asked.abs() < 1.0 || went.abs() < 1.0 { 1.0 } else { (asked / went).clamp(0.05, 20.0) }
                };
                let by = (right * scale(asked.0, missing.map(|m| m.0), right), down * scale(asked.1, missing.map(|m| m.1), down));
                let (x, y) = over;
                hands.send(vec![DiveInputOp::PointerMoveAbs { x, y }, DiveInputOp::PointerScroll { dx: by.0, dy: by.1 }]).await?;
                tokio::time::sleep(moment() * 2).await;
                (asked, missing) = (by, Some((right, down)));
            }
        }
    }
    Err(match *left {
        Left::TakenBack => "there was no free room on the canvas for the diagram. It was taken back",
        _ => "Excalidraw did not paste the diagram",
    }
    .into())
}

/// What is on the canvas now, or `None` when Excalidraw does not say.
async fn look<H: Hands, B: Board>(hands: &mut H, board: &B, ours: impl Fn(&Drawing) -> bool) -> Result<Option<Drawing>, String> {
    press(hands, Key::All).await?;
    selected(hands, board, ours).await
}

/// What is selected now. To ask changes nothing. `ours` says whether what came proves that it is the answer, and not
/// a scene that the user copied right then. When it does not, one that comes twice is.
async fn selected<H: Hands, B: Board>(hands: &mut H, board: &B, ours: impl Fn(&Drawing) -> bool) -> Result<Option<Drawing>, String> {
    let mut now = None;
    for answer in 0..ANSWERS {
        if answer > 0 {
            tokio::time::sleep(seen_by_all()).await;
        }
        // It listens before the key goes out, or the answer could be missed.
        let copied = board.expect(|text| Drawing::read(text).is_some(), patience());
        press(hands, Key::Copy).await?;
        let Some(copied) = copied.await else { return Ok(None) };
        now = Drawing::read(&copied);
        if board.is_ours(&copied, now.as_ref().is_some_and(&ours)) {
            break;
        }
    }
    Ok(now)
}

/// Looks until the diagram is there, or for as long as it may take to come. The last is whether it was seen to be
/// what is selected.
async fn settled<H: Hands, B: Board>(hands: &mut H, board: &B, before: &Drawing, placed: &Placed) -> Result<(Drawing, Outcome, bool), String> {
    let with = |now: &Drawing| {
        let mut after = before.clone();
        after.elements.extend(now.elements.clone());
        after
    };
    let ours = |now: &Drawing| matches!(compare(before, &with(now), placed), Outcome::Done | Outcome::Over { .. } | Outcome::Wrong { ours: true, .. });
    let mut last = None;
    for _ in 0..LOOKS {
        tokio::time::sleep(moment()).await;
        // A paste selects what it pasted. To ask for that alone keeps the rest of the drawing off the clipboard.
        let Some(now) = selected(hands, board, ours).await? else { continue };
        let only_new = now.elements.keys().all(|id| !before.elements.contains_key(id));
        let after = with(&now);
        let outcome = compare(before, &after, placed);
        if outcome == Outcome::Nothing {
            continue;
        }
        let there = matches!(outcome, Outcome::Done | Outcome::Over { .. });
        // What is wrong and stays as it is does not get right by itself.
        if there || last.as_ref() == Some(&after) {
            return Ok((after, outcome, only_new));
        }
        last = Some(after);
    }
    // Nothing new is selected, which is not yet that nothing is there.
    let after = look(hands, board, ours).await?.ok_or("Excalidraw did not hand out its drawing, so nobody knows whether the diagram is there")?;
    let outcome = compare(before, &after, placed);
    Ok((after, outcome, false))
}

/// Ctrl+Z, only while all is as it was seen last, and then a look at whether it took what is ours and nothing
/// else. What it took of others is put back.
async fn take_back<H: Hands, B: Board>(hands: &mut H, board: &B, before: &Drawing, seen: &Drawing) -> Result<(), String> {
    let left = |why: &str| format!("the diagram did not come out right and is still there, {why}");
    let ours = |id: &String| seen.elements.contains_key(id) && !before.elements.contains_key(id);
    let has_ours = |now: &Drawing| now.elements.keys().any(ours);
    if look(hands, board, has_ours).await?.is_none_or(|now| now.elements.len() != seen.elements.len() || now.changed_since(seen).is_some()) {
        return Err(left("for somebody changed the drawing meanwhile"));
    }
    // Once more right before the undo, for somebody may have drawn since.
    let Some(mut others) = look(hands, board, has_ours).await? else { return Err(left("for Excalidraw stopped to show its drawing")) };
    others.elements.retain(|id, _| !ours(id));
    // With the diagram gone, the rest as it was says the same.
    let known = |now: &Drawing| has_ours(now) || now.elements.len() == others.elements.len() && now.changed_since(&others).is_none();
    press(hands, Key::Undo).await?;
    let mut steps = 1;
    // To select is a step of its own for Excalidraw, and our Ctrl+A after the paste was one whenever something
    // else was there. What is selected now is then the diagram, as the paste left it: it is still there, and
    // one more takes it back. Otherwise one more could take what is not ours.
    if selected(hands, board, known).await?.is_some_and(|now| has_ours(&now)) {
        press(hands, Key::Undo).await?;
        steps += 1;
    }
    tokio::time::sleep(moment()).await;
    let unseen = "the diagram did not come out right, and Excalidraw did not show whether it was taken back";
    let now = look(hands, board, known).await?.ok_or(unseen)?;
    let whole = |now: &Drawing| now.changed_since(&others).is_none() && now.changed_since(before).is_none();
    if !whole(&now) {
        for _ in 0..steps {
            press(hands, Key::Redo).await?;
        }
        tokio::time::sleep(moment()).await;
        return Err(if look(hands, board, known).await?.is_some_and(|now| whole(&now)) {
            left("for to undo it took more than the diagram, which was put back")
        } else {
            "the diagram did not come out right, and to undo it changed something that is not ours. Look at the drawing".into()
        });
    }
    if has_ours(&now) { Err(left("for to undo it did not work")) } else { Ok(()) }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::diagram::{place, read};
    use std::collections::BTreeSet;
    use std::sync::{Arc, Mutex};

    fn order() -> Placed {
        place(&read(&json!({ "nodes": [{ "id": 1, "text": "Início" }, { "id": 2, "text": "Tem estoque?", "shape": "diamond" }, { "id": 3, "text": "Não há" }], "links": [{ "from": 1, "to": 2 }, { "from": 2, "to": 3, "text": "não" }] })).unwrap())
    }

    fn talk() -> Placed {
        place(&read(&json!({ "kind": "sequence", "nodes": [{ "id": 1, "text": "Cliente" }, { "id": 2, "text": "Loja" }], "links": [{ "from": 1, "to": 2, "text": "pedido" }, { "from": 2, "to": 2, "text": "confere" }, { "from": 2, "to": 1, "text": "confirmado" }] })).unwrap())
    }

    /// What Excalidraw does with a pasted sketch, by its code: every id is new, a label is a text of its own,
    /// an arrow is tied to what `start` and `end` name, and all goes to where the pointer is.
    pub(crate) fn pasted(before: &Drawing, text: &str, at: (f64, f64), round: usize) -> Drawing {
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["type"], "excalidraw-api/clipboard");
        assert!(!text.contains('\n'));
        let mut all = before.clone();
        let id = |old: &Value| format!("new-{round}-{}", old.as_str().unwrap());
        for (n, sketch) in v["elements"].as_array().unwrap().iter().enumerate() {
            let mut e = sketch.clone();
            let own = if sketch["id"].is_string() { id(&sketch["id"]) } else { format!("new-{round}-line{n}") };
            (e["id"], e["version"], e["isDeleted"]) = (json!(own), json!(2), json!(false));
            e["x"] = json!(e["x"].as_f64().unwrap() + at.0);
            e["y"] = json!(e["y"].as_f64().unwrap() + at.1);
            let e = e.as_object_mut().unwrap();
            let (label, start, end) = (e.remove("label"), e.remove("start"), e.remove("end"));
            if e["type"] == "arrow" {
                e.insert("startBinding".into(), json!({ "elementId": id(&start.unwrap()["id"]), "fixedPoint": [0.5, 1.0], "mode": "orbit" }));
                e.insert("endBinding".into(), json!({ "elementId": id(&end.unwrap()["id"]), "fixedPoint": [0.5, 0.0], "mode": "orbit" }));
                e.insert("startArrowhead".into(), Value::Null);
            }
            if let Some(label) = label {
                let words = label["text"].as_str().unwrap();
                let text = json!({ "id": format!("{own}-t"), "type": "text", "containerId": own, "originalText": words, "text": words.replace(' ', "\n"), "x": e["x"], "y": e["y"], "width": 10, "height": 25 });
                all.elements.insert(format!("{own}-t"), text);
            }
            all.elements.insert(own, Value::Object(e.clone()));
        }
        all
    }

    pub(crate) fn copied(drawing: &Drawing) -> String {
        json!({ "type": "excalidraw/clipboard", "elements": drawing.elements.values().collect::<Vec<_>>(), "files": {} }).to_string()
    }

    #[test]
    fn a_diagram_that_got_there_whole_is_done() {
        for placed in [order(), talk()] {
            let empty = Drawing::default();
            let after = Drawing::read(&copied(&pasted(&empty, &paste(&placed), (310.5, -80.0), 1))).unwrap();
            assert_eq!(compare(&empty, &after, &placed), Outcome::Done);
            // and beside what was there
            let twice = pasted(&after, &paste(&placed), (5000.0, 0.0), 2);
            assert_eq!(compare(&after, &twice, &placed), Outcome::Done);
        }
    }

    #[test]
    fn a_diagram_over_another_says_how_far_to_go() {
        let placed = order();
        let before = pasted(&Drawing::default(), &paste(&placed), (0.0, 0.0), 1);
        let after = pasted(&before, &paste(&placed), (30.0, 40.0), 2);
        let Outcome::Over { right, down } = compare(&before, &after, &placed) else { panic!() };
        assert_eq!(down, -40.0);
        let moved = pasted(&before, &paste(&placed), (30.0 + right, 40.0 + down), 3);
        assert_eq!(compare(&before, &moved, &placed), Outcome::Done);
    }

    /// Changes one element whose id ends so.
    fn spoil(drawing: &Drawing, end: &str, change: impl Fn(&mut Value)) -> Drawing {
        let mut other = drawing.clone();
        let (_, e) = other.elements.iter_mut().find(|(id, _)| id.ends_with(end)).unwrap();
        change(e);
        other
    }

    #[test]
    fn nothing_less_than_the_whole_diagram_is_done() {
        let placed = order();
        let empty = Drawing::default();
        let right = pasted(&empty, &paste(&placed), (0.0, 0.0), 1);
        let without = |end: &str| {
            let mut other = right.clone();
            other.elements.retain(|id, _| !id.ends_with(end));
            other
        };
        let more = |e: Value| {
            let mut other = right.clone();
            other.elements.insert("more".into(), e);
            other
        };
        for (what, after, ours) in [
            ("a text with no accent", spoil(&right, "s0-t", |e| e["originalText"] = json!("Inicio")), false),
            ("a shape less", without("s2"), true),
            ("a text less", without("s2-t"), true),
            ("an arrow less", without("a0"), true),
            ("the text of an arrow less", without("a1-t"), true),
            ("an arrow tied to nothing", spoil(&right, "a0", |e| e["endBinding"] = Value::Null), true),
            ("an arrow the other way", spoil(&right, "a0", |e| (e["startBinding"], e["endBinding"]) = (e["endBinding"].take(), e["startBinding"].take())), true),
            ("an arrow with no head", spoil(&right, "a0", |e| e["endArrowhead"] = Value::Null), true),
            ("a box for a diamond", spoil(&right, "s1", |e| e["type"] = json!("rectangle")), true),
            ("a shape that grew", spoil(&right, "s1", |e| e["height"] = json!(900)), true),
            ("a shape somewhere else", spoil(&right, "s2", |e| e["y"] = json!(9000)), true),
            ("a shape more", more(json!({ "type": "ellipse", "x": 0, "y": 0, "width": 5, "height": 5 })), false),
            ("a drawing by hand more", more(json!({ "type": "freedraw", "x": 0, "y": 0, "width": 5, "height": 5 })), false),
        ] {
            let outcome = compare(&empty, &after, &placed);
            assert!(matches!(&outcome, Outcome::Wrong { ours: o, .. } if *o == ours), "{what}: {outcome:?}");
        }
        assert_eq!(compare(&empty, &empty, &placed), Outcome::Nothing);
    }

    #[test]
    fn what_was_there_must_be_as_it_was_or_nothing_is_taken_back() {
        let placed = order();
        let before = pasted(&Drawing::default(), &paste(&talk()), (0.0, 0.0), 1);
        let after = pasted(&before, &paste(&placed), (4000.0, 0.0), 2);
        assert_eq!(compare(&before, &after, &placed), Outcome::Done);
        // by itself: a number of the version, and the order it is kept in
        let same = spoil(&after, "1-s0", |e| (e["version"], e["index"], e["boundElements"]) = (json!(9), json!("a9"), json!([])));
        assert_eq!(compare(&before, &same, &placed), Outcome::Done);
        for change in [|e: &mut Value| e["x"] = json!(7), |e: &mut Value| e["strokeColor"] = json!("red"), |e: &mut Value| e["isDeleted"] = json!(true)] {
            let touched = Drawing::read(&copied(&spoil(&after, "1-s0", change))).unwrap();
            assert!(matches!(compare(&before, &touched, &placed), Outcome::Wrong { ours: false, .. }));
        }
    }

    #[test]
    fn only_a_copy_of_excalidraw_is_a_drawing() {
        for other in ["", "Olá", "{}", "[1]", r#"{"type":"excalidraw/clipboard"}"#, r#"{"type":"excalidraw/clipboard","elements":[{"type":"text"}]}"#, r#"{"type":"excalidraw-api/clipboard","elements":[]}"#] {
            assert_eq!(Drawing::read(other), None, "{other}");
        }
        assert!(Drawing::read(r#"{"type":"excalidraw/clipboard","elements":[]}"#).unwrap().is_empty());
    }

    /// A canvas that does with the keys what Excalidraw does, at some zoom, and what may go wrong with it.
    #[derive(Default)]
    struct Canvas {
        now: Drawing,
        selected: BTreeSet<String>,
        /// What the hand at this computer did, as in Excalidraw's `history.ts`: to select is a step too, and what
        /// others draw is not. Read in its code, not seen in a browser yet.
        undo: Vec<Step>,
        /// The drawing and the selection before each undo.
        redo: Vec<(Drawing, BTreeSet<String>)>,
        /// An Excalidraw where to select is no step, and the undo takes what others drew since the paste as well.
        undo_takes_theirs: bool,
        /// How many times it did.
        took_theirs: usize,
        offered: String,
        copied: Option<String>,
        /// The place in the drawing under the pointer.
        under: (f64, f64),
        /// Where the pointer is, and where the user has it: there it goes when a request ends, by the code of the
        /// compositor.
        pointer: (f64, f64),
        user: (f64, f64),
        zoom: f64,
        pastes: usize,
        sent: Vec<DiveInputOp>,
        /// The keys go to the canvas only after a click.
        needs_click: bool,
        deaf: bool,
        /// What happens to the drawing after each paste.
        spoils: Option<fn(&mut Drawing)>,
        /// So many times it pastes nothing, as with the pointer over a button.
        refuses: usize,
        /// Somebody clicks beside it right after the paste.
        deselects: bool,
        /// What was selected when it was brought into view.
        shown: Option<BTreeSet<String>>,
        /// After so many batches the user stops it.
        stops_after: Option<usize>,
        batches: usize,
        /// After so many batches a text is being written, or another field or tab has the focus.
        looks_away_after: Option<usize>,
        /// Somebody draws along, from another computer, right after so many batches. The hand of the user at
        /// this one takes the controls away, which is a stop.
        draws_after: Option<usize>,
        /// The user copies a scene right before ours comes, the so many-th time that one is asked for.
        user_copies_at: Option<usize>,
        asked: usize,
        /// Each scene that came, and whether it was taken for ours.
        came: Vec<(String, bool)>,
    }

    fn users_scene() -> String {
        copied(&pasted(&Drawing::default(), &paste(&talk()), (3.0, 4.0), 77))
    }

    enum Step {
        /// What was selected before.
        Selected(BTreeSet<String>),
        /// What was put there, and what was there and selected before.
        Pasted(Vec<String>, Drawing, BTreeSet<String>),
    }

    impl Canvas {
        /// What Ctrl+A selects: a text in a shape goes with its shape.
        fn select(&self, only: impl Fn(&String) -> bool) -> BTreeSet<String> {
            self.now.elements.iter().filter(|(id, e)| !e["containerId"].is_string() && only(id)).map(|(id, _)| id.clone()).collect()
        }

        fn undo(&mut self) {
            let was = (self.now.clone(), self.selected.clone());
            match self.undo.pop() {
                None => return,
                Some(Step::Selected(before)) => self.selected = before,
                Some(Step::Pasted(ids, before, selected)) => {
                    if self.undo_takes_theirs {
                        self.took_theirs += usize::from(self.now.elements.contains_key("theirs") && !before.elements.contains_key("theirs"));
                        self.now = before;
                    } else {
                        self.now.elements.retain(|id, _| !ids.contains(id));
                    }
                    self.selected = selected;
                }
            }
            self.redo.push(was);
        }
    }

    const VIEW: View = View { x: -1000.0, y: -200.0, w: 2250.0, h: 1800.0 };
    const OVER: (f64, f64) = (500.0, 400.0);

    struct Hand(Arc<Mutex<Canvas>>);
    struct Shelf(Arc<Mutex<Canvas>>);

    impl Hands for Hand {
        async fn send(&mut self, ops: Vec<DiveInputOp>) -> Result<(), String> {
            let mut canvas = self.0.lock().unwrap();
            canvas.batches += 1;
            if canvas.stops_after.is_some_and(|after| canvas.batches > after) {
                return Err("stopped".into());
            }
            for op in ops {
                assert!(may_send(&op), "{op:?}");
                canvas.sent.push(op.clone());
                match op {
                    DiveInputOp::PointerMoveAbs { x, y } => canvas.pointer = (x, y),
                    DiveInputOp::PointerClick { .. } => canvas.needs_click = false,
                    DiveInputOp::PointerScroll { dx, dy } => {
                        assert_eq!(canvas.pointer, OVER, "over the canvas");
                        canvas.under = (canvas.under.0 + dx / canvas.zoom, canvas.under.1 + dy / canvas.zoom);
                    }
                    DiveInputOp::KeyCombo { .. } if canvas.needs_click || canvas.deaf => {}
                    DiveInputOp::KeyCombo { keys } if keys.len() == 3 => {
                        assert_eq!(keys, ["ctrl", "shift", "z"]);
                        if let Some((now, selected)) = canvas.redo.pop() {
                            canvas.now.elements.extend(now.elements);
                            canvas.selected = selected;
                        }
                    }
                    DiveInputOp::KeyCombo { keys } => match keys[1].as_str() {
                        "2" => canvas.shown = Some(canvas.selected.clone()),
                        "v" if canvas.refuses > 0 => canvas.refuses -= 1,
                        "a" => {
                            let all = canvas.select(|_| true);
                            if all != canvas.selected {
                                let before = std::mem::replace(&mut canvas.selected, all);
                                if !canvas.undo_takes_theirs {
                                    canvas.undo.push(Step::Selected(before));
                                }
                            }
                        }
                        "c" => {
                            let mut now = canvas.now.clone();
                            now.elements.retain(|id, e| canvas.selected.contains(e["containerId"].as_str().unwrap_or(id)));
                            canvas.copied = Some(copied(&now));
                        }
                        "v" => {
                            canvas.pastes += 1;
                            let before = canvas.now.clone();
                            let v: Value = serde_json::from_str(&canvas.offered).unwrap();
                            // all goes in the middle of the pointer
                            let far = |key: &str, size: &str| v["elements"].as_array().unwrap().iter().map(|e| e[key].as_f64().unwrap() + e[size].as_f64().unwrap_or(0.0)).fold(0.0, f64::max);
                            let off = (canvas.pointer.0 - OVER.0, canvas.pointer.1 - OVER.1);
                            let at = (off.0 + canvas.under.0 - far("x", "width") / 2.0, off.1 + canvas.under.1 - far("y", "height") / 2.0);
                            let mut now = pasted(&before, &canvas.offered, at, canvas.pastes);
                            if let Some(spoil) = canvas.spoils {
                                spoil(&mut now);
                            }
                            let ids: Vec<String> = now.elements.keys().filter(|id| !before.elements.contains_key(*id)).cloned().collect();
                            canvas.now = now;
                            let ours = canvas.select(|id| ids.contains(id));
                            let selected = std::mem::replace(&mut canvas.selected, ours);
                            canvas.undo.push(Step::Pasted(ids, before, selected));
                            canvas.redo.clear();
                            if canvas.deselects {
                                canvas.selected.clear();
                            }
                        }
                        "z" => canvas.undo(),
                        _ => {}
                    },
                    _ => {}
                }
            }
            canvas.pointer = canvas.user;
            if canvas.draws_after.is_some_and(|after| canvas.batches == after) {
                canvas.now.elements.insert("theirs".into(), json!({ "id": "theirs", "type": "freedraw", "x": 0, "y": 0, "width": 9, "height": 9 }));
            }
            Ok(())
        }

        async fn focus(&mut self) -> Result<Focus, String> {
            let canvas = self.0.lock().unwrap();
            Ok(match canvas.looks_away_after {
                Some(after) if canvas.batches >= after => Focus::Elsewhere,
                _ if canvas.needs_click => Focus::Nowhere,
                _ => Focus::Canvas,
            })
        }
    }

    impl Board for Shelf {
        async fn offer(&mut self, text: &str) -> Result<(), String> {
            self.0.lock().unwrap().offered = text.to_string();
            Ok(())
        }

        async fn pressing(&mut self) -> Result<(), String> {
            Ok(())
        }

        async fn was_read(&mut self, _: Duration) -> bool {
            true
        }

        fn expect(&self, is: fn(&str) -> bool, within: Duration) -> impl Future<Output = Option<String>> + Send {
            let canvas = Arc::clone(&self.0);
            let theirs = {
                let mut canvas = canvas.lock().unwrap();
                canvas.copied = None;
                canvas.asked += 1;
                (canvas.user_copies_at == Some(canvas.asked)).then(users_scene)
            };
            async move {
                let until = tokio::time::Instant::now() + within;
                while tokio::time::Instant::now() < until {
                    if let Some(text) = canvas.lock().unwrap().copied.take() {
                        let text = theirs.unwrap_or(text);
                        return Some(text).filter(|text| is(text));
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                None
            }
        }

        fn is_ours(&self, copied: &str, proven: bool) -> bool {
            let came = &mut self.0.lock().unwrap().came;
            let ours = proven || came.iter().any(|(one, _)| one == copied);
            came.push((copied.to_string(), ours));
            ours
        }
    }

    /// Draws `placed` on `canvas`: what came of it, and the canvas after it.
    async fn drawn(canvas: Canvas, placed: &Placed) -> (Result<Shown, Failed>, Canvas) {
        let canvas = Arc::new(Mutex::new(Canvas { zoom: if canvas.zoom == 0.0 { 1.0 } else { canvas.zoom }, ..canvas }));
        let (mut hands, mut board) = (Hand(Arc::clone(&canvas)), Shelf(Arc::clone(&canvas)));
        let done = tokio::time::timeout(Duration::from_secs(10), draw(&mut hands, &mut board, VIEW, placed)).await.unwrap();
        drop((hands, board));
        (done, Arc::into_inner(canvas).unwrap().into_inner().unwrap())
    }

    #[tokio::test]
    async fn an_empty_canvas_takes_it_at_once() {
        for placed in [order(), talk()] {
            let (done, canvas) = drawn(Canvas::default(), &placed).await;
            assert_eq!((done, canvas.pastes), (Ok(Shown::InView), 1));
            assert!(!canvas.sent.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. })));
            assert_eq!(compare(&Drawing::default(), &canvas.now, &placed), Outcome::Done);
        }
    }

    #[tokio::test]
    async fn a_scene_that_the_user_copies_meanwhile_is_not_taken_for_the_drawing() {
        let old = pasted(&Drawing::default(), &paste(&talk()), (9000.0, 0.0), 90);
        let spoils: fn(&mut Drawing) = |now| now.elements.retain(|id, _| !id.ends_with("a0") || id.starts_with("new-90"));
        for (now, spoils) in [(Drawing::default(), None), (old.clone(), None), (old, Some(spoils))] {
            let (done, plain) = drawn(Canvas { now: now.clone(), spoils, ..Canvas::default() }, &order()).await;
            assert!(plain.asked >= 2 && plain.came.last().unwrap().1);
            for at in 1..=plain.asked {
                let (with, canvas) = drawn(Canvas { now: now.clone(), spoils, user_copies_at: Some(at), ..Canvas::default() }, &order()).await;
                assert_eq!((&with, canvas.pastes), (&done, plain.pastes), "at {at}");
                assert!(canvas.now == plain.now, "at {at}");
                let theirs: Vec<bool> = canvas.came.iter().filter(|(text, _)| *text == users_scene()).map(|(_, ours)| *ours).collect();
                assert_eq!(theirs, [false], "at {at}");
            }
        }
    }

    #[tokio::test]
    async fn it_is_brought_into_view_alone_wherever_the_pointer_was() {
        let before = pasted(&Drawing::default(), &paste(&talk()), (-200.0, -150.0), 90);
        for old in [Drawing::default(), before] {
            for user in [(0.0, 0.0), OVER, (9000.0, 0.0)] {
                let (done, canvas) = drawn(Canvas { user, now: old.clone(), ..Canvas::default() }, &order()).await;
                assert_eq!(done, Ok(Shown::InView));
                let shown = canvas.shown.expect("it was brought into view");
                assert!(!shown.is_empty() && shown.iter().all(|id| !old.elements.contains_key(id)));
                assert!(matches!(canvas.sent.last(), Some(DiveInputOp::KeyCombo { keys }) if keys == &["shift", "2"]));
            }
        }
    }

    /// The letters decide, not how many shapes there are.
    #[test]
    fn letters_under_twelve_pixels_are_too_small() {
        assert_eq!(VIEW.free(), OVER);
        let wide = |fits: f64| [50.0, 0.0, 50.0 + (VIEW.w - BESIDE) / fits, 10.0];
        let high = |fits: f64| [0.0, -70.0, 10.0, -70.0 + (VIEW.h - BARS - ABOVE) / fits];
        for all in [wide, high as fn(f64) -> [f64; 4]] {
            assert_eq!(VIEW.letters(all(2.0)), 20.0, "never over 100%");
            assert_eq!(VIEW.letters(all(0.6001)), 12.0);
            assert!(VIEW.letters(all(0.6001)) >= READS && VIEW.letters(all(0.5999)) < READS);
            assert_eq!(VIEW.letters(all(0.5999)), 10.0);
        }
        // as measured in Chrome with a page of 1281 by 801 and one of 2561 by 1601: 40% and 90% of 2460
        let page = |w, h| View { x: 0.0, y: 0.0, w, h: h + BARS };
        assert_eq!((page(1281.0, 801.0).letters([0.0, 0.0, 2460.0, 340.0]), page(2561.0, 1601.0).letters([0.0, 0.0, 2460.0, 340.0])), (8.0, 18.0));
    }

    #[tokio::test]
    async fn a_diagram_with_letters_too_small_stays_whole_and_is_said_to_be_so() {
        for (w, shown) in [(VIEW.w, Shown::InView), (BESIDE + 120.0, Shown::TooSmall)] {
            let canvas = Arc::new(Mutex::new(Canvas { zoom: 1.0, ..Canvas::default() }));
            let done = draw(&mut Hand(Arc::clone(&canvas)), &mut Shelf(Arc::clone(&canvas)), View { w, ..VIEW }, &order()).await;
            assert_eq!(done, Ok(shown));
            let canvas = canvas.lock().unwrap();
            assert_eq!(compare(&Drawing::default(), &canvas.now, &order()), Outcome::Done);
            assert!(canvas.shown.is_some());
        }
    }

    /// It is there and right, so it stays; the one who asked hears that it may be off the screen.
    #[tokio::test]
    async fn the_view_does_not_move_without_the_focus_or_for_a_selection_that_is_not_ours() {
        let old = pasted(&Drawing::default(), &paste(&talk()), (9000.0, 0.0), 90);
        for now in [Drawing::default(), old] {
            let (_, whole) = drawn(Canvas { now: now.clone(), ..Canvas::default() }, &order()).await;
            for (looks_away_after, deselects) in [(Some(whole.batches - 1), false), (None, true)] {
                let (done, canvas) = drawn(Canvas { now: now.clone(), looks_away_after, deselects, ..Canvas::default() }, &order()).await;
                assert_eq!((done, canvas.pastes), (Ok(Shown::MaybeNot), 1));
                assert_eq!(canvas.shown, None);
                assert!(!canvas.sent.iter().any(|op| matches!(op, DiveInputOp::KeyCombo { keys } if keys == &["shift", "2"])));
                assert_eq!(compare(&now, &canvas.now, &order()), Outcome::Done);
            }
        }
    }

    #[tokio::test]
    async fn a_paste_that_does_nothing_is_tried_again_and_not_for_ever() {
        let (done, canvas) = drawn(Canvas { refuses: 1, ..Canvas::default() }, &order()).await;
        assert_eq!((done, canvas.pastes), (Ok(Shown::InView), 1));
        assert_eq!(compare(&Drawing::default(), &canvas.now, &order()), Outcome::Done);
        let (done, canvas) = drawn(Canvas { refuses: 99, ..Canvas::default() }, &order()).await;
        assert!(done.unwrap_err().why.contains("did not paste"));
        assert_eq!(canvas.refuses, 99 - TRIES);
    }

    #[tokio::test]
    async fn it_goes_beside_what_is_there_at_any_zoom() {
        let (old, placed) = (talk(), order());
        for zoom in [1.0, 0.5, 2.0, 0.1] {
            let before = pasted(&Drawing::default(), &paste(&old), (-200.0, -150.0), 90);
            let (done, canvas) = drawn(Canvas { now: before.clone(), zoom, ..Canvas::default() }, &placed).await;
            assert_eq!(done, Ok(Shown::InView), "at {zoom}");
            assert!(canvas.pastes > 1 && canvas.pastes <= TRIES);
            assert_eq!(compare(&before, &canvas.now, &placed), Outcome::Done, "at {zoom}");
        }
    }

    #[tokio::test]
    async fn what_came_out_wrong_is_taken_back_and_said() {
        let before = pasted(&Drawing::default(), &paste(&talk()), (9000.0, 0.0), 90);
        let spoils: fn(&mut Drawing) = |now| now.elements.retain(|id, _| !id.ends_with("a0") || id.starts_with("new-90"));
        let (done, canvas) = drawn(Canvas { now: before.clone(), spoils: Some(spoils), ..Canvas::default() }, &order()).await;
        let failed = done.unwrap_err();
        assert!(failed.why.ends_with("It was taken back"));
        assert_eq!(failed.left, Left::TakenBack);
        assert_eq!((canvas.now, canvas.pastes), (before, 1));
    }

    #[tokio::test]
    async fn nothing_is_taken_back_once_somebody_else_drew() {
        let spoils: fn(&mut Drawing) = |now| now.elements.retain(|id, _| !id.ends_with("a0"));
        let mut kept = 0;
        for after in 1..24 {
            let (done, canvas) = drawn(Canvas { spoils: Some(spoils), draws_after: Some(after), ..Canvas::default() }, &order()).await;
            let Failed { why: err, left } = done.unwrap_err();
            if canvas.batches < after {
                continue;
            }
            assert!(canvas.now.elements.contains_key("theirs"), "after {after}: {err}");
            // and what is said of ours is so
            let there = canvas.now.elements.keys().any(|id| id.starts_with("new-"));
            assert_eq!(err.ends_with("It was taken back"), !there, "after {after}: {err}");
            assert_eq!(left == Left::TakenBack, !there, "after {after}: {err}");
            kept += usize::from(there);
        }
        assert!(kept > 0, "it was seen in time at least once");
    }

    /// Whatever the undo of the real one does, what somebody else drew is there at the end. What comes between
    /// the last Ctrl+A and the undo is not seen: two places, a few milliseconds.
    #[tokio::test]
    async fn an_undo_that_takes_what_somebody_else_drew_is_undone_and_said() {
        let spoils: fn(&mut Drawing) = |now| now.elements.retain(|id, _| !id.ends_with("a0") || id.starts_with("new-90"));
        let old = pasted(&Drawing::default(), &paste(&talk()), (9000.0, 0.0), 90);
        let mut took = 0;
        for before in [Drawing::default(), old] {
            let mut lost = Vec::new();
            for after in 1..24 {
                // what was there is a step of the user's own, and one undo too many would take it
                let own = Step::Pasted(before.elements.keys().cloned().collect(), Drawing::default(), BTreeSet::new());
                let undo = if before.is_empty() { Vec::new() } else { vec![own] };
                let canvas = Canvas { now: before.clone(), undo, spoils: Some(spoils), draws_after: Some(after), undo_takes_theirs: true, ..Canvas::default() };
                let (done, canvas) = drawn(canvas, &order()).await;
                let Failed { why: err, left } = done.unwrap_err();
                if canvas.batches < after {
                    continue;
                }
                if !canvas.now.elements.contains_key("theirs") {
                    lost.push(after);
                    continue;
                }
                assert_eq!(canvas.now.changed_since(&before), None, "after {after}: {err}");
                if canvas.took_theirs > 0 {
                    assert!(err.contains("which was put back"), "after {after}: {err}");
                    assert_eq!(left, Left::Unknown);
                }
                took += canvas.took_theirs;
            }
            assert!(lost.len() == 2 && lost[1] == lost[0] + 1, "{lost:?}");
        }
        assert!(took > 0, "the undo took it at least once");
    }

    #[tokio::test]
    async fn a_stop_ends_it_wherever_it_is_and_nothing_is_done() {
        let (_, whole) = drawn(Canvas::default(), &order()).await;
        for after in 0..whole.batches {
            let (done, canvas) = drawn(Canvas { stops_after: Some(after), ..Canvas::default() }, &order()).await;
            // the third thing that goes out is the paste
            let left = if after < 2 { Left::Nothing } else { Left::Unknown };
            // by the last one it is there and right already
            let last = after + 1 == whole.batches;
            assert_eq!(done, if last { Ok(Shown::MaybeNot) } else { Err(Failed { why: "stopped".into(), left }) });
            assert_eq!(canvas.batches, after + 1, "nothing more was tried");
        }
    }

    #[tokio::test]
    async fn a_page_that_does_not_answer_gets_one_click_and_no_diagram() {
        let (done, canvas) = drawn(Canvas { needs_click: true, ..Canvas::default() }, &order()).await;
        assert_eq!((done, canvas.sent.iter().filter(|op| matches!(op, DiveInputOp::PointerClick { .. })).count()), (Ok(Shown::InView), 1));
        let (done, canvas) = drawn(Canvas { deaf: true, ..Canvas::default() }, &order()).await;
        let failed = done.unwrap_err();
        assert!(failed.why.contains("nothing was drawn"));
        assert_eq!((failed.left, canvas.pastes), (Left::Nothing, 0));
    }

    #[tokio::test]
    async fn no_key_goes_out_once_the_canvas_has_no_focus() {
        let spoils: fn(&mut Drawing) = |now| now.elements.retain(|id, _| !id.ends_with("a0") || id.starts_with("new-90"));
        let old = pasted(&Drawing::default(), &paste(&talk()), (9000.0, 0.0), 90);
        // it comes out wrong, so the keys that take it back are among these
        let (_, whole) = drawn(Canvas { now: old.clone(), spoils: Some(spoils), ..Canvas::default() }, &order()).await;
        assert!(whole.sent.iter().any(|op| matches!(op, DiveInputOp::KeyCombo { keys } if keys == &["ctrl", "z"])));
        for after in 0..whole.batches {
            let (done, canvas) = drawn(Canvas { now: old.clone(), spoils: Some(spoils), looks_away_after: Some(after), ..Canvas::default() }, &order()).await;
            assert!(done.unwrap_err().why.contains("no more keys were sent"));
            assert_eq!(canvas.batches, after);
            assert!(!canvas.sent.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. })));
        }
    }

    #[test]
    fn only_the_keys_of_the_drawing_may_go_out() {
        let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(ToString::to_string).collect() };
        for key in Key::EVERY {
            assert!(may_send(&combo(key.chord())), "{key:?}");
        }
        let others: [&[&str]; 11] =
            [&["ctrl", "x"], &["ctrl", "w"], &["ctrl", "y"], &["ctrl", "shift", "v"], &["ctrl", "z", "z"], &["super", "a"], &["v"], &["shift", "1"], &["2"], &["ctrl"], &[]];
        for keys in others {
            assert!(!may_send(&combo(keys)), "{keys:?}");
        }
        let click = |button, count| DiveInputOp::PointerClick { x: None, y: None, button, count };
        assert!(may_send(&click(lume_wm::DiveMouseButton::Left, 1)));
        assert!(!may_send(&click(lume_wm::DiveMouseButton::Left, 2)));
        assert!(!may_send(&click(lume_wm::DiveMouseButton::Right, 1)));
        assert!(!may_send(&DiveInputOp::TypeText { text: "a".into() }));
        assert!(!may_send(&DiveInputOp::KeySym { keysym: "Delete".into(), pressed: true }));
    }

    // ---- by hand, in a virtual machine, with lume-comp and Excalidraw in a real browser

    /// The hands of the Dive on one window, one key at a time through a lease of lume-comp.
    struct Real {
        /// Its own words, for the client of `lume-wm` does not say yet that the window is pinned.
        line: tokio::io::BufReader<tokio::net::UnixStream>,
        lease: u64,
        comp: std::path::PathBuf,
        window: String,
        ops: Vec<DiveInputOp>,
        /// What happens, once, right before the focus is looked at for the so manieth time.
        trip: Option<(usize, String)>,
        looked: usize,
    }

    impl Real {
        fn pressed(&self, key: Key) -> usize {
            self.ops.iter().filter(|op| matches!(op, DiveInputOp::KeyCombo { keys } if keys == key.chord())).count()
        }
    }

    /// Runs one of the commands of the script in a variable, to its end.
    async fn runs(name: &str) {
        let done = tokio::process::Command::new("sh").args(["-c", &var(name)]).stdout(std::process::Stdio::null()).status().await.unwrap();
        assert!(done.success(), "{name}");
    }

    impl Hands for Real {
        async fn send(&mut self, ops: Vec<DiveInputOp>) -> Result<(), String> {
            assert!(ops.iter().all(may_send), "{ops:?}");
            self.ops.extend(ops.iter().cloned());
            let request = json!({ "op": "dive_input", "lease_id": self.lease, "ops": ops, "target_window_id": self.window, "target_pinned": true });
            ask(&mut self.line, request).await.map(drop)
        }

        /// The window by lume-comp. The place in the page is told by the page of this test: the Dive will have to
        /// read it from the accessibility tree.
        async fn focus(&mut self) -> Result<Focus, String> {
            self.looked += 1;
            if let Some((_, what)) = self.trip.take_if(|(at, _)| *at == self.looked) {
                if what == "other window" { runs("DIVE_AREA_OTHER").await } else { drop(page(&what).await) }
            }
            let state = lume_wm::lume_comp::snapshot_at(&self.comp).await.map_err(|e| e.to_string())?;
            let there = state.windows.iter().any(|w| w.focused && w.id == self.window);
            let place = asks("/foco").await;
            let is = |what: &str| place[what] == json!(true);
            Ok(match () {
                () if there && is("quadro") && !is("editavel") => Focus::Canvas,
                () if there && is("corpo") => Focus::Nowhere,
                () => Focus::Elsewhere,
            })
        }
    }

    async fn ask(line: &mut tokio::io::BufReader<tokio::net::UnixStream>, request: Value) -> Result<Value, String> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        line.get_mut().write_all(format!("{request}\n").as_bytes()).await.map_err(|e| e.to_string())?;
        loop {
            let mut answer = String::new();
            if line.read_line(&mut answer).await.map_err(|e| e.to_string())? == 0 {
                return Err("lume-comp closed the line".into());
            }
            let answer: Value = serde_json::from_str(&answer).map_err(|e| e.to_string())?;
            match answer["ok"].as_bool() {
                Some(true) => return Ok(answer),
                Some(false) => return Err(answer["error"].as_str().unwrap_or("refused").to_string()),
                // news, and no answer
                None => {}
            }
        }
    }

    fn var(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
    }

    /// Asks the server of the page to do something, and gives its answer.
    async fn page(what: &str) -> Value {
        asks(&format!("/do/{what}")).await
    }

    async fn asks(what: &str) -> Value {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut line = tokio::net::TcpStream::connect(var("DIVE_AREA_PAGE")).await.unwrap();
        line.write_all(format!("GET {what} HTTP/1.0\r\n\r\n").as_bytes()).await.unwrap();
        let mut all = String::new();
        line.read_to_string(&mut all).await.unwrap();
        let (_, body) = all.split_once("\r\n\r\n").unwrap();
        serde_json::from_str(body).unwrap_or_else(|_| panic!("{what}: {all}"))
    }

    async fn hands(layout: &str) -> (Real, Lent, View) {
        let comp = std::path::PathBuf::from(var("DIVE_AREA_COMP"));
        let state = lume_wm::lume_comp::snapshot_at(&comp).await.unwrap();
        let w = state.windows.iter().find(|w| w.focused).expect("a window has the focus");
        let to = Program::of(w.pid).expect("the window has a program");
        let mut line = tokio::io::BufReader::new(tokio::net::UnixStream::connect(&comp).await.unwrap());
        ask(&mut line, json!({ "op": "action", "action": { "type": "set_input", "kb_layout": layout } })).await.unwrap();
        let lease = ask(&mut line, json!({ "op": "dive_acquire", "mode": "act", "holder": "d15b" })).await.unwrap()["lease_id"].as_u64().unwrap();
        let mut tries = 0;
        let borrowed = loop {
            // a copy of the user may come just as the clipboard is read
            match crate::clipboard::borrow_at(var("DIVE_AREA_SOCKET").into(), var("DIVE_AREA_PHONE").into()).await {
                Ok(borrowed) => break borrowed,
                Err(why) => assert!(tries < 20, "{why:?}"),
            }
            tries += 1;
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let view = View { x: w.x.into(), y: w.y.into(), w: w.width.into(), h: w.height.into() };
        (Real { line, lease, comp, window: w.id.clone(), ops: Vec::new(), trip: None, looked: 0 }, Lent { borrowed, to }, view)
    }

    fn wanted(placed: &Placed) -> Value {
        json!({
            "shapes": placed.shapes.iter().map(|s| json!([kind_of(s.form), s.text])).collect::<Vec<_>>(),
            "arrows": placed.arrows.iter().map(|a| json!([a.from, a.to, a.text])).collect::<Vec<_>>(),
            "lines": placed.lines.len(),
        })
    }

    #[tokio::test]
    #[ignore = "needs a session of its own"]
    async fn on_a_real_canvas_the_diagrams_are_drawn() {
        let all = crate::diagram::tests::cases();
        for round in 1..=var("DIVE_AREA_ROUNDS").parse::<usize>().unwrap() {
            for name in var("DIVE_AREA_CASES").split(',') {
                let placed = crate::diagram::place(&crate::diagram::tests::told(all.iter().find(|(n, _)| *n == name).unwrap().1.clone()));
                // in the last two rounds something is there already
                let old = round > 3;
                page(if old { "old" } else { "clear" }).await;
                let was = page("scene").await;
                // the keyboard of the user, and another one
                let layout = if round % 2 == 1 { "br" } else { "us" };
                let (mut hands, mut board, view) = hands(layout).await;
                let start = tokio::time::Instant::now();
                let done = draw(&mut hands, &mut board, view, &placed).await;
                let took = start.elapsed().as_millis();
                let back = board.borrowed.give_back().await;
                let gave = start.elapsed().as_millis();
                let (sent, copies) = (hands.ops.len(), hands.pressed(Key::Copy));
                drop(hands.line);
                tokio::time::sleep(Duration::from_millis(700)).await;
                println!("RODADA {}", json!({
                    "case": name, "round": round, "old": old, "ms": took, "ms_back": gave, "sent": sent, "copies": copies, "layout": layout, "back": format!("{back:?}"),
                    "done": if matches!(done, Ok(Shown::InView | Shown::TooSmall)) { None } else { Some(format!("{done:?}")) }, "small": done == Ok(Shown::TooSmall), "window": view.w, "wanted": wanted(&placed), "was": was, "scene": page("scene").await,
                }));
            }
        }
        // what was given back is there for as long as this runs
        println!("ACABOU");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    /// Shift+2 goes out for our selection with the canvas in focus and for nothing else, and changes no drawing.
    #[tokio::test]
    #[ignore = "needs a session of its own"]
    async fn on_a_real_canvas_the_view_moves_only_for_what_is_ours() {
        for layout in ["br", "us"] {
            // the fifth look is before the copy that shows the diagram, and the sixth right before the key
            for (at, trip) in [(0, "nothing"), (6, "field"), (6, "editing"), (5, "deselect"), (5, "theirs"), (6, "other window")] {
                page("clear").await;
                let (mut hands, mut board, view) = hands(layout).await;
                hands.trip = Some((at, trip.to_string()));
                let done = draw(&mut hands, &mut board, view, &order()).await;
                let shows = hands.pressed(Key::Show);
                if trip == "other window" {
                    runs("DIVE_AREA_OTHER_END").await;
                }
                tokio::time::sleep(Duration::from_millis(700)).await;
                let scene = page("scene").await;
                let (mut again, mut undone) = (Value::Null, Value::Null);
                if trip == "nothing" {
                    press(&mut hands, Key::Show).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    again = page("scene").await;
                    press(&mut hands, Key::Undo).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    undone = page("scene").await;
                }
                let back = board.borrowed.give_back().await;
                println!("VISTA {}", json!({
                    "layout": layout, "trip": trip, "done": format!("{done:?}"), "shows": shows, "shapes": order().shapes.len(),
                    "scene": scene, "again": again, "undone": undone, "back": format!("{back:?}"),
                }));
            }
        }
        println!("ACABOU");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    /// Somebody else draws from another computer. `steps` is what `take_back` does without the look that makes it stop.
    #[tokio::test]
    #[ignore = "needs a session of its own"]
    async fn on_a_real_canvas_an_undo_takes_only_what_is_ours() {
        for round in 1..=3 {
            for old in [false, true] {
                for theirs in ["nobody", "before the last look", "without a look"] {
                    page(if old { "old" } else { "clear" }).await;
                    let (mut hands, mut board, view) = hands("br").await;
                    let before = look(&mut hands, &board, |_| true).await.unwrap().expect("the drawing before");
                    board.offer(&paste(&order())).await.unwrap();
                    board.pressing().await.unwrap();
                    press_at(&mut hands, Some(view.free()), Key::Paste).await.unwrap();
                    let read = board.was_read(patience()).await;
                    let (after, _, _) = settled(&mut hands, &board, &before, &order()).await.unwrap();
                    let ids_in = |scene: &Value| -> Vec<String> {
                        let all = scene["elements"].as_array().unwrap().iter();
                        all.filter(|e| e["isDeleted"] != json!(true)).filter_map(|e| Some(e["id"].as_str()?.to_string())).collect()
                    };
                    let ours: Vec<&String> = after.elements.keys().filter(|id| !before.elements.contains_key(*id)).collect();
                    let with_theirs = if theirs == "nobody" { Vec::new() } else { ids_in(&page("theirs").await) };
                    let said = if theirs == "without a look" {
                        let mut undos = 1;
                        press(&mut hands, Key::Undo).await.unwrap();
                        let now = selected(&mut hands, &board, |_| true).await.unwrap();
                        if now.is_some_and(|now| now.elements.keys().any(|id| after.elements.contains_key(id) && !before.elements.contains_key(id))) {
                            press(&mut hands, Key::Undo).await.unwrap();
                            undos += 1;
                        }
                        format!("{undos} undos")
                    } else {
                        format!("{:?}", take_back(&mut hands, &board, &before, &after).await)
                    };
                    let back = board.borrowed.give_back().await;
                    drop(hands.line);
                    tokio::time::sleep(Duration::from_millis(700)).await;
                    let ids = ids_in(&page("scene").await);
                    println!("DESFAZER {}", json!({
                        "round": round, "old": old, "theirs": theirs, "read": read, "said": said, "back": format!("{back:?}"),
                        "ours_pasted": ours.len(), "ours_with_theirs": ours.iter().filter(|id| with_theirs.contains(id)).count(),
                        "ours_left": ours.iter().filter(|id| ids.contains(id)).count(),
                        "before": before.elements.len(), "before_left": before.elements.keys().filter(|id| ids.contains(id)).count(),
                        "theirs_there": ids.iter().any(|id| id == "theirs"),
                    }));
                }
            }
        }
        println!("ACABOU");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
