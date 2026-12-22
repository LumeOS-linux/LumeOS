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

use serde_json::{Value, json};

use crate::diagram::{Form, Placed, Shape};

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
        return Outcome::Wrong { why: "nothing was pasted".into(), ours: false };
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::diagram::{place, read};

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
            ("nothing", empty.clone(), false),
        ] {
            let outcome = compare(&empty, &after, &placed);
            assert!(matches!(&outcome, Outcome::Wrong { ours: o, .. } if *o == ours), "{what}: {outcome:?}");
        }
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
}
