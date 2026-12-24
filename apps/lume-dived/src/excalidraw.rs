// SPDX-License-Identifier: GPL-3.0-or-later
//! A diagram on its way into Excalidraw, and what a picture of the canvas tells of it.
//!
//! [`paste`] writes what Excalidraw takes: a sketch of each element, from which it measures the texts and ties
//! the arrows itself. That text goes to the one window beside the clipboard of the user, see [`Hands::paste`].
//!
//! Nothing is ever copied to look at the drawing: Excalidraw could only do that over what the user has on the
//! clipboard. So [`draw`] goes to a view with nothing in it, pastes once, and looks at pictures. They show that
//! the diagram came, that it is whole and how big it is, and not that an arrow is tied to its shape: that is
//! left to the user, and said. Nothing is taken back either, for a Ctrl+Z after a paste that did not happen
//! would take the work of the user.

use std::time::Duration;

use lume_wm::DiveInputOp;
use serde_json::{Value, json};

use crate::canvas_photo::{ABOVE, BELOW, Photo, seen, size_of};
use crate::diagram::{FONT, Form, Placed};
use crate::scene::page_focus::Place;

/// How far an arrow stays from the shape it is tied to, as when it is drawn by hand.
const APART: f64 = 5.0;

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

/// The place of `placed`: left, top, right, bottom.
fn bounds(placed: &Placed) -> [f64; 4] {
    let shapes = placed.shapes.iter().flat_map(|s| [(s.x, s.y), (s.x + s.w, s.y + s.h)]);
    let lines = placed.lines.iter().flat_map(|(x, from, to)| [(*x, *from), (*x, *to)]);
    let points = shapes.chain(lines).chain(placed.arrows.iter().flat_map(|a| a.points.iter().copied()));
    points.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |[l, t, r, b], (x, y)| [l.min(x), t.min(y), r.max(x), b.max(y)])
}

// ---- on the screen

/// How the text, the keys and the pointer get to the window of the drawing, and how it is looked at. Whoever has
/// it has checked that window and asks the brake before each one; an error, a stop among them, ends it all.
pub(crate) trait Hands {
    /// All of `ops` in one request: when it ends the pointer goes back to where the user has it.
    async fn send(&mut self, ops: Vec<DiveInputOp>) -> Result<(), String>;
    /// Where a key would go now.
    async fn focus(&mut self) -> Result<Focus, String>;
    /// Offers `text` to this window alone, beside the clipboard, and pastes it with the pointer at `at`, in one
    /// request. Returns once the window read it, or when it did not in time.
    async fn paste(&mut self, text: &str, at: (f64, f64)) -> Result<(), NotPasted>;
    /// The window as it is on the screen. It stays in the Dive, and a private window is in none.
    async fn photo(&mut self) -> Result<Photo, String>;
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum NotPasted {
    /// What is on the clipboard was copied in this browser. It would paste that, and lose it to anything else.
    CopiedHere,
    /// The keys did not go out.
    Refused(String),
    /// The keys went out, or may have, and nobody read the text in time.
    Unread,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Focus {
    /// On the canvas, with no text of it being written.
    Canvas,
    /// On nothing in the page of the drawing, so that a click on the canvas takes it from nobody.
    Nowhere,
    /// On a text being written, another field or another tab, or it is not known.
    Elsewhere,
}

impl From<Place> for Focus {
    fn from(place: Place) -> Self {
        match place {
            Place::Canvas => Self::Canvas,
            Place::Nowhere => Self::Nowhere,
            Place::Elsewhere(_) => Self::Elsewhere,
        }
    }
}

/// Brings what is selected into view, at 100% or less. It is in no undo and changes no drawing. The only key of
/// the drawing beside the paste, which goes out with its text.
const SHOW: [&str; 2] = ["shift", "2"];

/// Whether `op` is something the drawing sends. Whoever puts the hands to work refuses the rest.
pub(crate) fn may_send(op: &DiveInputOp) -> bool {
    match op {
        DiveInputOp::KeyCombo { keys } => keys.as_slice() == SHOW,
        DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => true,
        DiveInputOp::PointerClick { button, count, .. } => *button == lume_wm::DiveMouseButton::Left && *count == 1,
        _ => false,
    }
}

/// The window of the drawing, as the compositor has it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct View {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

impl View {
    /// Where to paste: halfway down what is seen of the canvas, so that the most fits. Not in the middle across: an
    /// empty canvas has a menu there, and Excalidraw pastes nothing while the pointer is on a button.
    fn free(self) -> (f64, f64) {
        (self.x + self.w * 2.0 / 3.0, self.y + f64::midpoint(ABOVE, self.h - BELOW))
    }
}

/// How the diagram is there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shown {
    /// All of it, in a place that was empty.
    Whole,
    /// The same, with letters smaller than [`READS`].
    TooSmall,
    /// Something came, and it is not seen whether it is all in view and beside what was there.
    Unsure,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Failed {
    /// Nothing was pasted.
    CopiedHere,
    /// Nothing was pasted.
    NoRoom,
    /// Nothing was pasted.
    Stopped(String),
    /// It may be there, or not. Never to be tried again.
    NotSeen,
}

/// What the user is told.
pub(crate) const fn says(end: &Result<Shown, Failed>) -> &'static str {
    match end {
        Ok(Shown::Whole) => "Desenhei. Confira as ligações.",
        Ok(Shown::TooSmall) => "Desenhei. É grande: aproxime para ler e confira as ligações.",
        Ok(Shown::Unsure) => "Desenhei, mas não vi se ficou inteiro e em lugar livre. Olhe o quadro.",
        Err(Failed::CopiedHere) => "Você copiou algo neste navegador, e desenhar agora apagaria essa cópia. Cole onde precisa, copie outra coisa em outro programa, e peça de novo.",
        Err(Failed::NoRoom) => "Não achei um lugar vazio no quadro, então não desenhei.",
        Err(Failed::Stopped(_)) => "Parei antes de desenhar.",
        Err(Failed::NotSeen) => "Não vi o desenho aparecer. Olhe o quadro antes de pedir de novo.",
    }
}

/// The smallest letter that is read without effort, in pixels of the window.
const READS: f64 = 12.0;
/// How many times the canvas is moved to find an empty view.
const MOVES: usize = 4;
/// How many pictures are waited for the diagram in.
const LOOKS: usize = 8;

/// The browser draws what it was sent a moment later.
fn moment() -> Duration {
    Duration::from_millis(if cfg!(test) { 1 } else { 150 })
}

/// Puts `placed` on the canvas, at most once, and says what is seen of it.
pub(crate) async fn draw<H: Hands>(hands: &mut H, view: View, placed: &Placed) -> Result<Shown, Failed> {
    let at = view.free();
    on_the_canvas(hands, at).await.map_err(Failed::Stopped)?;
    let empty = empty_view(hands, view).await?;
    // Finding it took a while.
    if hands.focus().await.map_err(Failed::Stopped)? != Focus::Canvas {
        return Err(Failed::Stopped("the canvas lost the focus".into()));
    }
    match hands.paste(&paste(placed), at).await {
        Ok(()) | Err(NotPasted::Unread) => {}
        Err(NotPasted::CopiedHere) => return Err(Failed::CopiedHere),
        Err(NotPasted::Refused(why)) => return Err(Failed::Stopped(why)),
    }

    // From here on it may be there, so that a picture that fails is a diagram that was not seen.
    let there = arrived(hands, &empty).await.ok_or(Failed::NotSeen)?;
    let whole = bounds(placed);
    // What goes past the view that was empty may be over something.
    let clear = size_of(there, &empty, whole).is_some();
    if !matches!(hands.focus().await, Ok(Focus::Canvas)) || hands.send(vec![DiveInputOp::KeyCombo { keys: SHOW.map(Into::into).to_vec() }]).await.is_err() {
        return Ok(Shown::Unsure);
    }
    tokio::time::sleep(moment() * 2).await;
    let Ok(now) = hands.photo().await else { return Ok(Shown::Unsure) };
    let size = seen(&now, Some(&empty)).and_then(|there| size_of(there, &now, whole));
    Ok(match size.filter(|_| clear) {
        None => Shown::Unsure,
        Some(size) if size * FONT < READS => Shown::TooSmall,
        Some(_) => Shown::Whole,
    })
}

/// Gives the canvas the focus with one click, if nothing has it.
async fn on_the_canvas<H: Hands>(hands: &mut H, at: (f64, f64)) -> Result<(), String> {
    let mut clicked = false;
    // The accessibility tree tells of the click a little later.
    for _ in 0..LOOKS {
        match hands.focus().await? {
            Focus::Canvas => return Ok(()),
            Focus::Elsewhere => return Err("the canvas of Excalidraw is not what has the focus".into()),
            Focus::Nowhere if clicked => {}
            Focus::Nowhere => {
                hands.send(vec![DiveInputOp::PointerClick { x: Some(at.0), y: Some(at.1), button: lume_wm::DiveMouseButton::Left, count: 1 }]).await?;
                clicked = true;
            }
        }
        tokio::time::sleep(moment()).await;
    }
    Err("the canvas of Excalidraw did not take the focus".into())
}

/// A picture of the canvas with none of the drawing in it, after it was moved there if it had to be.
async fn empty_view<H: Hands>(hands: &mut H, view: View) -> Result<Photo, Failed> {
    let mut last = hands.photo().await.map_err(Failed::Stopped)?;
    if seen(&last, None).is_none() {
        return Ok(last);
    }
    let (x, y) = view.free();
    // Both ways, or a long line would look as if it were a part of the page that stays.
    let by = DiveInputOp::PointerScroll { dx: (view.w * 0.9).round() + 7.0, dy: (view.h * 0.9).round() + 13.0 };
    for _ in 0..MOVES {
        hands.send(vec![DiveInputOp::PointerMoveAbs { x, y }, by.clone()]).await.map_err(Failed::Stopped)?;
        tokio::time::sleep(moment() * 2).await;
        let now = hands.photo().await.map_err(Failed::Stopped)?;
        // What did not move along is of the page: the menu and the hints of an empty canvas.
        if seen(&now, Some(&last)).is_none() {
            return Ok(now);
        }
        last = now;
    }
    Err(Failed::NoRoom)
}

/// Where the diagram is once two pictures show it the same.
async fn arrived<H: Hands>(hands: &mut H, empty: &Photo) -> Option<[f64; 4]> {
    let mut last = None;
    for _ in 0..LOOKS {
        tokio::time::sleep(moment()).await;
        let there = seen(&hands.photo().await.ok()?, Some(empty));
        if there.is_some() && there == last {
            return there;
        }
        last = there;
    }
    last
}

#[cfg(test)]
pub(crate) mod tests {
    use image::{Rgb, RgbImage};

    use super::*;
    use crate::diagram::{place, read};

    const VIEW: View = View { x: 100.0, y: 50.0, w: 1280.0, h: 930.0 };

    fn order() -> Placed {
        place(&read(&json!({ "nodes": [{ "id": 1, "text": "Início" }, { "id": 2, "text": "Tem estoque?", "shape": "diamond" }, { "id": 3, "text": "Não há" }], "links": [{ "from": 1, "to": 2 }, { "from": 2, "to": 3, "text": "não" }] })).unwrap())
    }

    /// A box in the drawing: left, top, right, bottom.
    type Area = [f64; 4];

    /// A canvas that can be moved, with a page before it.
    struct Canvas {
        drawn: Vec<Area>,
        /// The menu of an empty canvas: it stays where it is, until something is pasted.
        menu: Option<Area>,
        pan: (f64, f64),
        zoom: f64,
        focus: Vec<Focus>,
        /// What is pasted, by what of the diagram.
        pastes: fn(Area) -> Option<Area>,
        answer: Result<(), NotPasted>,
        /// The pointer of the user is in the window, and the browser sees it there.
        pointer: Option<(f64, f64)>,
        photos_left: usize,
        sent: Vec<DiveInputOp>,
        pasted: usize,
    }

    impl Default for Canvas {
        fn default() -> Self {
            Self { drawn: vec![], menu: None, pan: (0.0, 0.0), zoom: 1.0, focus: vec![], pastes: Some, answer: Ok(()), pointer: None, photos_left: 99, sent: vec![], pasted: 0 }
        }
    }

    impl Hands for Canvas {
        async fn send(&mut self, ops: Vec<DiveInputOp>) -> Result<(), String> {
            for op in ops {
                assert!(may_send(&op), "{op:?}");
                match &op {
                    DiveInputOp::PointerScroll { dx, dy } => self.pan = (self.pan.0 + dx / self.zoom, self.pan.1 + dy / self.zoom),
                    DiveInputOp::KeyCombo { .. } => {
                        // in the middle of the page, in steps of 10%
                        let [l, t, r, b] = *self.drawn.last().unwrap();
                        let fits = ((VIEW.w - 300.0) / (r - l)).min((VIEW.h - 330.0) / (b - t)).min(1.0);
                        self.zoom = (fits * 10.0).floor() / 10.0;
                        self.pan = ((l + r) / 2.0 - 760.0 / self.zoom, (t + b) / 2.0 - 540.0 / self.zoom);
                    }
                    _ => {}
                }
                self.sent.push(op);
            }
            Ok(())
        }

        async fn focus(&mut self) -> Result<Focus, String> {
            Ok(if self.focus.is_empty() { Focus::Canvas } else { self.focus.remove(0) })
        }

        async fn paste(&mut self, text: &str, at: (f64, f64)) -> Result<(), NotPasted> {
            assert!(text.contains("excalidraw-api/clipboard"));
            self.pasted += 1;
            if matches!(self.answer, Err(NotPasted::CopiedHere | NotPasted::Refused(_))) {
                return self.answer.clone();
            }
            let (x, y) = self.pointer.unwrap_or((at.0 - VIEW.x, at.1 - VIEW.y));
            let [l, t, r, b] = bounds(&order());
            let (x, y) = (x / self.zoom + self.pan.0, y / self.zoom + self.pan.1);
            let (w, h) = ((r - l) / 2.0, (b - t) / 2.0);
            if let Some(area) = (self.pastes)([x - w, y - h, x + w, y + h]) {
                self.drawn.push(area);
                self.menu = None;
            }
            self.answer.clone()
        }

        async fn photo(&mut self) -> Result<Photo, String> {
            self.photos_left = self.photos_left.checked_sub(1).ok_or("a private window is in front")?;
            let mut picture = RgbImage::from_pixel(VIEW.w as u32, VIEW.h as u32, Rgb([255; 3]));
            let mut frame = |[l, t, r, b]: Area| {
                for x in (l as i64).max(0)..=(r as i64).min(picture.width().into()) {
                    for y in (t as i64).max(0)..=(b as i64).min(picture.height().into()) {
                        let edge = (x - l as i64).min(r as i64 - x).min(y - t as i64).min(b as i64 - y) < 2;
                        if edge && x < picture.width().into() && y < picture.height().into() {
                            picture.put_pixel(x as u32, y as u32, Rgb([30; 3]));
                        }
                    }
                }
            };
            let on_page = |v: f64, pan: f64| (v - pan) * self.zoom;
            for [l, t, r, b] in &self.drawn {
                frame([on_page(*l, self.pan.0), on_page(*t, self.pan.1), on_page(*r, self.pan.0), on_page(*b, self.pan.1)]);
            }
            // the tools and the panel are no part of the drawing
            frame([20.0, 140.0, 220.0, 600.0]);
            frame([400.0, 145.0, 900.0, 190.0]);
            self.menu.into_iter().for_each(frame);
            Ok(Photo { picture, scale: 1.0 })
        }
    }

    async fn drawn(mut canvas: Canvas) -> (Result<Shown, Failed>, Canvas) {
        let end = draw(&mut canvas, VIEW, &order()).await;
        (end, canvas)
    }

    fn overlaps(a: &Area, b: &Area) -> bool {
        a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
    }

    #[test]
    fn the_text_is_what_excalidraw_takes() {
        let text = paste(&order());
        assert!(!text.contains('\n'));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["type"], "excalidraw-api/clipboard");
        let all = v["elements"].as_array().unwrap();
        let of = |kind: &str| all.iter().filter(|e| e["type"] == kind).collect::<Vec<_>>();
        assert_eq!((of("rectangle").len(), of("diamond").len(), of("arrow").len()), (2, 1, 2));
        assert_eq!((&of("arrow")[1]["start"]["id"], &of("arrow")[1]["end"]["id"]), (&json!("s1"), &json!("s2")));
        assert_eq!(of("diamond")[0]["label"]["text"], "Tem estoque?");
    }

    #[tokio::test]
    async fn an_empty_canvas_takes_it_at_once() {
        let (end, canvas) = drawn(Canvas::default()).await;
        assert_eq!(end, Ok(Shown::Whole));
        assert_eq!((canvas.pasted, canvas.sent.len()), (1, 1), "the key that shows it alone");
        assert_eq!(says(&end), "Desenhei. Confira as ligações.");
    }

    #[tokio::test]
    async fn the_menu_of_an_empty_canvas_is_no_drawing() {
        let (end, canvas) = drawn(Canvas { menu: Some([440.0, 300.0, 840.0, 700.0]), ..Canvas::default() }).await;
        assert_eq!((end, canvas.pasted), (Ok(Shown::Whole), 1));
    }

    #[tokio::test]
    async fn it_never_goes_over_what_is_there() {
        for zoom in [0.7, 0.8, 1.0] {
            // also a line longer than the window, up and down
            for old in [[300.0, 300.0, 700.0, 600.0], [600.0, -9000.0, 602.0, 9000.0]] {
                let (end, canvas) = drawn(Canvas { drawn: vec![old], zoom, ..Canvas::default() }).await;
                assert_eq!(end, Ok(Shown::Whole), "{zoom} {old:?}");
                assert!(!overlaps(&canvas.drawn[0], &canvas.drawn[1]));
            }
        }
        let full = vec![[-90_000.0, 0.0, 90_000.0, 1.0]; 1];
        let grid = (-200..200).map(|n| [-90_000.0, f64::from(n) * 333.0, 90_000.0, f64::from(n) * 333.0 + 1.0]).chain(full).collect();
        let (end, canvas) = drawn(Canvas { drawn: grid, ..Canvas::default() }).await;
        assert_eq!((end, canvas.pasted), (Err(Failed::NoRoom), 0));
    }

    /// Nothing is pasted twice, and no key takes anything back.
    #[tokio::test]
    async fn a_paste_that_is_not_seen_is_said_and_left_alone() {
        for answer in [Ok(()), Err(NotPasted::Unread)] {
            let (end, canvas) = drawn(Canvas { pastes: |_| None, answer, ..Canvas::default() }).await;
            assert_eq!((end, canvas.pasted, canvas.sent.len()), (Err(Failed::NotSeen), 1, 0));
        }
        // it was read late, and it is there
        let (end, _) = drawn(Canvas { answer: Err(NotPasted::Unread), ..Canvas::default() }).await;
        assert_eq!(end, Ok(Shown::Whole));
    }

    #[tokio::test]
    async fn what_does_not_look_like_the_diagram_is_not_called_whole() {
        let (flat, thin): (fn(Area) -> Option<Area>, fn(Area) -> Option<Area>) = (|[l, t, r, _]| Some([l, t, r, t + 40.0]), |[l, t, _, b]| Some([l, t, l + 60.0, b]));
        for pastes in [flat, thin] {
            let (end, _) = drawn(Canvas { pastes, ..Canvas::default() }).await;
            assert_eq!(end, Ok(Shown::Unsure));
        }
    }

    /// Where the user has the pointer the diagram may go past the view that was empty.
    #[tokio::test]
    async fn what_goes_past_the_empty_view_is_not_called_whole() {
        let (end, _) = drawn(Canvas { pointer: Some((1270.0, 500.0)), ..Canvas::default() }).await;
        assert_eq!(end, Ok(Shown::Unsure));
    }

    #[tokio::test]
    async fn a_copy_of_the_same_browser_stops_it_before_anything_is_drawn() {
        let (end, canvas) = drawn(Canvas { answer: Err(NotPasted::CopiedHere), ..Canvas::default() }).await;
        assert_eq!((&end, canvas.drawn.len(), canvas.sent.len()), (&Err(Failed::CopiedHere), 0, 0));
        assert!(says(&end).starts_with("Você copiou algo neste navegador"));
    }

    #[tokio::test]
    async fn without_the_focus_nothing_is_pasted_and_nothing_pressed() {
        let (end, canvas) = drawn(Canvas { focus: vec![Focus::Elsewhere], ..Canvas::default() }).await;
        assert!(matches!(end, Err(Failed::Stopped(_))) && canvas.pasted == 0 && canvas.sent.is_empty());
        // it left while the view was looked for
        let (end, canvas) = drawn(Canvas { focus: vec![Focus::Canvas, Focus::Elsewhere], ..Canvas::default() }).await;
        assert!(matches!(end, Err(Failed::Stopped(_))) && canvas.pasted == 0 && canvas.sent.is_empty());
        // and after the paste: it is there, and is not brought into view
        let (end, canvas) = drawn(Canvas { focus: vec![Focus::Canvas, Focus::Canvas, Focus::Elsewhere], ..Canvas::default() }).await;
        assert_eq!((end, canvas.pasted, canvas.sent.len()), (Ok(Shown::Unsure), 1, 0));
        // one click when nothing has it, however long the tree takes to say so
        let (end, canvas) = drawn(Canvas { focus: vec![Focus::Nowhere, Focus::Nowhere, Focus::Canvas], ..Canvas::default() }).await;
        assert_eq!(end, Ok(Shown::Whole));
        assert_eq!(canvas.sent.iter().filter(|op| matches!(op, DiveInputOp::PointerClick { .. })).count(), 1);
    }

    #[tokio::test]
    async fn no_picture_means_no_diagram_or_one_that_was_not_seen() {
        let (end, canvas) = drawn(Canvas { photos_left: 0, ..Canvas::default() }).await;
        assert!(matches!(end, Err(Failed::Stopped(_))) && canvas.pasted == 0);
        let (end, canvas) = drawn(Canvas { photos_left: 1, ..Canvas::default() }).await;
        assert_eq!((end, canvas.pasted), (Err(Failed::NotSeen), 1));
    }

    #[test]
    fn only_the_key_that_shows_it_may_go_out() {
        let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(ToString::to_string).collect() };
        assert!(may_send(&combo(&SHOW)));
        let others: [&[&str]; 9] = [&["ctrl", "a"], &["ctrl", "c"], &["ctrl", "x"], &["ctrl", "v"], &["ctrl", "z"], &["ctrl", "shift", "z"], &["shift", "1"], &["2"], &[]];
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
}
