// SPDX-License-Identifier: GPL-3.0-or-later
//! A diagram as the user asked for it, and where each part of it goes.
//!
//! The model only says what there is: shapes, links and their texts. [`read`] takes that from its
//! answer and [`place`] gives every part a size and a place, by the rules of a tidy drawing: nothing
//! over anything else, no text cut, every arrow from border to border. How it gets into the drawing
//! program is for `excalidraw.rs`; nothing here knows about a screen.
//!
//! Sizes are those of Excalidraw with its own font at 20 px, whose letters were measured in the font
//! file. They are rounded up, so a text never needs more room there than it got here.

use std::collections::BTreeMap;

use serde_json::Value;

/// More than this is no drawing that anybody reads, and most likely a mistake of the model.
const MOST_NODES: usize = 60;
const MOST_LINKS: usize = 120;
const LONGEST_TEXT: usize = 200;

pub(crate) const FONT: f64 = 20.0;
const LINE: f64 = 25.0;
/// What Excalidraw keeps free around a text in a shape.
const PADDING: f64 = 10.0;
const GRID: f64 = 20.0;
/// Free space between two shapes side by side, and between two layers.
const BESIDE: f64 = 60.0;
const BETWEEN: f64 = 80.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Steps and decisions, a system and its parts, or a tree.
    Flow,
    Mind,
    Sequence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Box,
    Diamond,
    Ellipse,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Node {
    pub(crate) text: String,
    pub(crate) form: Form,
}

/// From one node to another, by their places in [`Diagram::nodes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Diagram {
    pub(crate) kind: Kind,
    /// From left to right, and not from top to bottom.
    pub(crate) to_the_right: bool,
    pub(crate) nodes: Vec<Node>,
    pub(crate) links: Vec<Link>,
}

/// The diagram in the answer of a model, or what is wrong with it, for the model to mend. Nothing is
/// guessed: a link to a shape that is not there is an error, not a new shape.
pub(crate) fn read(v: &Value) -> Result<Diagram, String> {
    let word = |v: &Value| match v {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let text_of = |v: &Value, what: &str| -> Result<String, String> {
        let text = match v {
            Value::Null => return Ok(String::new()),
            Value::String(text) => text.trim().to_string(),
            v => word(v).ok_or(format!("the text of {what} is not a text"))?,
        };
        let text: String = text.replace("\r\n", "\n").replace('\t', " ").chars().filter(|c| *c == '\n' || !c.is_control()).collect();
        if text.chars().count() > LONGEST_TEXT {
            return Err(format!("the text of {what} has more than {LONGEST_TEXT} letters"));
        }
        Ok(text)
    };
    let kind = match v["kind"].as_str().map(str::trim) {
        Some("flow" | "tree") => Kind::Flow,
        Some("mind") => Kind::Mind,
        Some("sequence") => Kind::Sequence,
        None if v["kind"].is_null() => Kind::Flow,
        _ => return Err(format!("`kind` is flow, tree, mind or sequence, not {}", v["kind"])),
    };
    let to_the_right = match v["direction"].as_str().map(str::trim) {
        Some("right") => true,
        Some("down") => false,
        None if v["direction"].is_null() => false,
        _ => return Err(format!("`direction` is down or right, not {}", v["direction"])),
    };
    let nodes = v["nodes"].as_array().filter(|nodes| !nodes.is_empty()).ok_or("`nodes` has no shapes")?;
    if nodes.len() > MOST_NODES {
        return Err(format!("more than {MOST_NODES} shapes"));
    }
    let mut ids = BTreeMap::new();
    let mut read = Vec::new();
    for (at, node) in nodes.iter().enumerate() {
        let id = word(&node["id"]).ok_or(format!("shape {} has no `id`", at + 1))?;
        let text = text_of(&node["text"], &format!("shape {id}"))?;
        if text.is_empty() {
            return Err(format!("shape {id} has no `text`"));
        }
        let form = match node["shape"].as_str().map(str::trim) {
            Some("box" | "rectangle") => Form::Box,
            Some("diamond") => Form::Diamond,
            Some("ellipse") => Form::Ellipse,
            None if node["shape"].is_null() => Form::Box,
            _ => return Err(format!("`shape` is box, diamond or ellipse, not {}", node["shape"])),
        };
        if ids.insert(id.clone(), at).is_some() {
            return Err(format!("two shapes have the id {id}"));
        }
        read.push(Node { text, form });
    }
    let no_links = Vec::new();
    let links = match &v["links"] {
        Value::Null => &no_links,
        links => links.as_array().ok_or("`links` is not a list")?,
    };
    if links.len() > MOST_LINKS {
        return Err(format!("more than {MOST_LINKS} links"));
    }
    let mut told: Vec<Link> = Vec::new();
    for (at, link) in links.iter().enumerate() {
        let end = |key: &str| {
            let id = word(&link[key]).ok_or(format!("link {} has no `{key}`", at + 1))?;
            ids.get(&id).copied().ok_or(format!("link {} goes to {id}, and no shape has that id", at + 1))
        };
        let link = Link { from: end("from")?, to: end("to")?, text: text_of(&link["text"], &format!("link {}", at + 1))? };
        // In a sequence the same message may be sent twice; elsewhere the same arrow is one arrow.
        if kind == Kind::Sequence || !told.contains(&link) {
            told.push(link);
        }
    }
    Ok(Diagram { kind, to_the_right, nodes: read, links: told })
}

/// How wide a letter is at most, in parts of the size of the font.
fn letter(c: char) -> f64 {
    match c {
        '\'' | 'i' | 'l' | 'í' => 0.25,
        ',' | '.' | ':' | ';' | '|' | '‘' => 0.3,
        '!' | 'j' | '’' => 0.35,
        ' ' | '"' => 0.4,
        '(' | ')' | '-' | '1' | 'r' | '“' | '”' | 'º' | 'ª' | '°' => 0.45,
        '?' | '[' | ']' | 'f' => 0.5,
        '*' | '+' | '<' | '=' | '>' | 'I' | 'L' | '^' | 'c' | 'e' | 'k' | 'n' | 'p' | 'q' | 's' | 'u' | 'v' | 'y' | '{' | '}' | 'á' | 'à' | 'â'
        | 'ã' | 'ú' | 'ü' | 'ç' | 'Í' | '•' => 0.55,
        '/' | '4' | '7' | 'H' | 'J' | 'V' | 'Y' | '\\' | '`' | 'a' | 'b' | 'g' | 'h' | 'o' | 't' | 'x' | 'z' | 'é' | 'ê' | 'ó' | 'ô' | 'õ' => 0.6,
        '3' | '5' | '6' | '8' | '9' | 'C' | 'K' | 'N' | 'S' | 'X' | 'd' | 'Ç' | '«' => 0.65,
        '0' | '2' | 'A' | 'F' | 'P' | '_' | 'm' | 'w' | '~' | 'Á' | 'À' | 'Â' | 'Ã' | '»' => 0.7,
        '$' | '&' | 'E' | 'R' | 'U' | 'É' | 'Ê' | 'Ú' | '–' | '…' | '€' => 0.75,
        '#' | 'B' | 'D' | 'G' | 'M' | 'O' | 'Q' | 'W' | 'Ó' | 'Ô' | 'Õ' => 0.8,
        '@' | 'Z' => 0.85,
        'T' => 0.9,
        '%' | '—' => 0.95,
        // the widest of the font, and one of another font may be wider
        c if (c as u32) < 0x250 => 1.25,
        _ => 1.5,
    }
}

fn length(text: &str) -> f64 {
    text.chars().map(letter).sum::<f64>() * FONT
}

/// The room `text` takes when no line is longer than `most`: its longest line, and all of them.
fn room(text: &str, most: f64) -> (f64, f64) {
    let (mut longest, mut lines) = (0.0_f64, 0);
    for paragraph in text.split('\n') {
        let mut line = 0.0;
        lines += 1;
        for word in paragraph.split(' ') {
            let mut word = length(word);
            let space = if line > 0.0 { letter(' ') * FONT } else { 0.0 };
            if line > 0.0 && line + space + word > most {
                longest = longest.max(line);
                (line, lines) = (0.0, lines + 1);
            } else {
                line += space;
            }
            // a word longer than a line is broken, and never fills one to the end
            let whole = most - 1.5 * FONT;
            while word > most {
                (word, lines, longest) = (word - whole, lines + 1, longest.max(most));
            }
            line += word;
        }
        longest = longest.max(line);
    }
    (longest, f64::from(lines) * LINE)
}

fn up(size: f64) -> f64 {
    (size / GRID).ceil() * GRID
}

/// Width and height of a shape, with its text whole in it.
fn size(node: &Node) -> (f64, f64) {
    let (w, h) = room(&node.text, if node.form == Form::Box { 240.0 } else { 160.0 });
    // a little more, for a text as wide as its room must not be broken by a rounding
    let (w, h) = (w + PADDING + 2.0, h + PADDING);
    match node.form {
        Form::Box => (up(w + 20.0).max(120.0), up(h + 20.0).max(60.0)),
        Form::Diamond => (up(w * 2.0).max(160.0), up(h * 2.0).max(100.0)),
        Form::Ellipse => (up(w * std::f64::consts::SQRT_2 + 2.0).max(120.0), up(h * std::f64::consts::SQRT_2 + 2.0).max(60.0)),
    }
}

/// The room of the text of a link. Excalidraw gives it lines of 220 at least.
fn label(text: &str) -> (f64, f64) {
    if text.is_empty() { (0.0, 0.0) } else { room(text, 11.0 * FONT) }
}

type Point = (f64, f64);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shape {
    /// The node it is, or whose turn it is: see `turn`.
    pub(crate) node: usize,
    /// In a sequence, a small box on the line of `node` that a message starts from or gets to.
    pub(crate) turn: bool,
    pub(crate) form: Form,
    pub(crate) text: String,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
}

impl Shape {
    fn middle(&self) -> Point {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// `from` and `to` are places in [`Placed::shapes`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Arrow {
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) points: Vec<Point>,
    pub(crate) text: String,
    pub(crate) head: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Placed {
    /// The nodes first, in their order.
    pub(crate) shapes: Vec<Shape>,
    pub(crate) arrows: Vec<Arrow>,
    /// The line below each one of a sequence: x, and from where to where.
    pub(crate) lines: Vec<(f64, f64, f64)>,
}

/// Gives everything its place. What does not come out tidy is tried again with more room.
pub(crate) fn place(diagram: &Diagram) -> Placed {
    let mut best: Option<(usize, Placed)> = None;
    let mut more = 1.0;
    for _ in 0..10 {
        let mut placed = match diagram.kind {
            Kind::Sequence => sequence(diagram, more),
            Kind::Mind => mind(diagram, more).unwrap_or_else(|| flow(diagram, more)),
            Kind::Flow => flow(diagram, more),
        };
        to_the_corner(&mut placed);
        let wrong = faults(&placed).len();
        if best.as_ref().is_none_or(|(least, _)| wrong < *least) {
            best = Some((wrong, placed));
        }
        if wrong == 0 {
            break;
        }
        more *= 1.25;
    }
    best.map(|(_, placed)| placed).unwrap_or_default()
}

fn to_the_corner(placed: &mut Placed) {
    let points = placed.arrows.iter().flat_map(|a| a.points.iter().copied());
    let corners = placed.shapes.iter().map(|s| (s.x, s.y));
    let (left, top) = points.chain(corners).fold((f64::MAX, f64::MAX), |(x, y), p| (x.min(p.0), y.min(p.1)));
    for shape in &mut placed.shapes {
        (shape.x, shape.y) = (shape.x - left, shape.y - top);
    }
    for point in placed.arrows.iter_mut().flat_map(|a| a.points.iter_mut()) {
        *point = (point.0 - left, point.1 - top);
    }
    for line in &mut placed.lines {
        *line = (line.0 - left, line.1 - top, line.2 - top);
    }
}

// ---- what may be wrong with a drawing

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn of(shape: &Shape) -> Self {
        Self { x: shape.x, y: shape.y, w: shape.w, h: shape.h }
    }

    fn grown(self, by: f64) -> Self {
        Self { x: self.x - by, y: self.y - by, w: self.w + 2.0 * by, h: self.h + 2.0 * by }
    }

    fn meets(self, other: Self) -> bool {
        self.x < other.x + other.w && other.x < self.x + self.w && self.y < other.y + other.h && other.y < self.y + self.h
    }

    fn is_crossed_by(self, a: Point, b: Point) -> bool {
        let (mut from, mut to) = (0.0_f64, 1.0_f64);
        for (start, way, low, high) in [(a.0, b.0 - a.0, self.x, self.x + self.w), (a.1, b.1 - a.1, self.y, self.y + self.h)] {
            if way.abs() < 1e-9 {
                if start <= low || start >= high {
                    return false;
                }
                continue;
            }
            let (one, two) = ((low - start) / way, (high - start) / way);
            (from, to) = (from.max(one.min(two)), to.min(one.max(two)));
        }
        from < to
    }
}

/// Where Excalidraw writes the text of an arrow: on its middle point, or in the middle of its middle part.
fn middle_of(points: &[Point]) -> Point {
    let at = points.len() / 2;
    if points.len() % 2 == 1 {
        return points[at];
    }
    ((points[at - 1].0 + points[at].0) / 2.0, (points[at - 1].1 + points[at].1) / 2.0)
}

fn label_of(arrow: &Arrow) -> Option<Rect> {
    let (w, h) = label(&arrow.text);
    let (x, y) = middle_of(&arrow.points);
    (w > 0.0).then_some(Rect { x: x - w / 2.0, y: y - h / 2.0, w, h })
}

/// All that is over something else.
pub(crate) fn faults(placed: &Placed) -> Vec<String> {
    let mut found = Vec::new();
    let name = |at: usize| format!("{at} {:?}", placed.shapes[at].text);
    for (at, one) in placed.shapes.iter().enumerate() {
        for (to, other) in placed.shapes.iter().enumerate().skip(at + 1) {
            if Rect::of(one).grown(4.0).meets(Rect::of(other)) {
                found.push(format!("shape {} is over {}", name(at), name(to)));
            }
        }
    }
    let labels: Vec<Option<Rect>> = placed.arrows.iter().map(label_of).collect();
    for (at, arrow) in placed.arrows.iter().enumerate() {
        for (shape, rect) in placed.shapes.iter().map(Rect::of).enumerate() {
            let its_own = shape == arrow.from || shape == arrow.to;
            if !its_own && arrow.points.windows(2).any(|p| rect.grown(4.0).is_crossed_by(p[0], p[1])) {
                found.push(format!("arrow {at} goes over {}", name(shape)));
            }
            if labels[at].is_some_and(|label| label.meets(rect)) {
                found.push(format!("the text of arrow {at} is over {}", name(shape)));
            }
        }
        let Some(label) = labels[at] else { continue };
        for (other, second) in placed.arrows.iter().enumerate().filter(|(other, _)| *other != at) {
            if other > at && labels[other].is_some_and(|other| label.meets(other)) {
                found.push(format!("the texts of arrows {at} and {other} are over each other"));
            }
            if second.points.windows(2).any(|p| label.is_crossed_by(p[0], p[1])) {
                found.push(format!("arrow {other} goes over the text of arrow {at}"));
            }
        }
    }
    found
}

// ---- layers: flows, systems and trees

/// One place in a layer: a node, or where a long link goes through. `along` is the way the diagram
/// goes, from a layer to the next; `across` is inside the layer.
#[derive(Debug, Clone, Copy)]
struct Item {
    node: Option<usize>,
    along: f64,
    across: f64,
    middle: f64,
    /// More room after it, for a link that comes back to the same shape.
    after: f64,
}

/// The layer of each node, and which links go against the flow.
fn layers(nodes: usize, links: &[Link]) -> (Vec<usize>, Vec<bool>) {
    fn visit(node: usize, links: &[Link], state: &mut [u8], back: &mut [bool], done: &mut Vec<usize>) {
        state[node] = 1;
        for (at, link) in links.iter().enumerate().filter(|(_, l)| l.from == node) {
            match state[link.to] {
                0 => visit(link.to, links, state, back, done),
                1 => back[at] = true,
                _ => {}
            }
        }
        state[node] = 2;
        done.push(node);
    }
    let (mut state, mut back, mut done) = (vec![0; nodes], vec![false; links.len()], Vec::new());
    let first = (0..nodes).filter(|n| !links.iter().any(|l| l.to == *n && l.from != *n));
    for node in first.chain(0..nodes).collect::<Vec<_>>() {
        if state[node] == 0 {
            visit(node, links, &mut state, &mut back, &mut done);
        }
    }
    let mut layer = vec![0; nodes];
    for node in done.into_iter().rev() {
        for (_, link) in links.iter().enumerate().filter(|(at, l)| l.from == node && !back[*at]) {
            layer[link.to] = layer[link.to].max(layer[node] + 1);
        }
    }
    (layer, back)
}

/// Places as near as can be to `wanted`, in the same order and `apart` from each other.
fn spread(wanted: &[f64], apart: &[f64]) -> Vec<f64> {
    let mut start = vec![0.0; wanted.len()];
    for at in 1..wanted.len() {
        start[at] = start[at - 1] + apart[at - 1];
    }
    // blocks that move together: their mean place and how many they are
    let mut blocks: Vec<(f64, usize)> = Vec::new();
    for (want, start) in wanted.iter().zip(&start) {
        blocks.push((want - start, 1));
        while let [.., (before, many), (last, more)] = blocks[..]
            && before > last
        {
            blocks.truncate(blocks.len() - 2);
            let all = many + more;
            blocks.push(((before * many as f64 + last * more as f64) / all as f64, all));
        }
    }
    let places = blocks.iter().flat_map(|(place, many)| std::iter::repeat_n(*place, *many));
    places.zip(start).map(|(place, start)| place + start).collect()
}

#[allow(clippy::too_many_lines)]
fn flow(diagram: &Diagram, more: f64) -> Placed {
    let (layer, back) = layers(diagram.nodes.len(), &diagram.links);
    let turn = |(x, y): Point| if diagram.to_the_right { (y, x) } else { (x, y) };
    let labels: Vec<Point> = diagram.links.iter().map(|l| turn(label(&l.text))).collect();
    let mut sizes: Vec<(f64, f64)> = diagram.nodes.iter().map(size).collect();
    // boxes of one layer are of one size
    for at in 0..sizes.len() {
        let peers = (0..sizes.len()).filter(|n| layer[*n] == layer[at] && diagram.nodes[*n].form == Form::Box);
        if diagram.nodes[at].form == Form::Box {
            sizes[at] = peers.fold(sizes[at], |(w, h), n| (w.max(size(&diagram.nodes[n]).0), h.max(size(&diagram.nodes[n]).1)));
        }
    }

    let deep = layer.iter().max().map_or(0, |last| last + 1);
    let mut items: Vec<Item> = Vec::new();
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); deep];
    for (at, node) in sizes.iter().enumerate() {
        let (across, along) = turn(*node);
        let own = diagram.links.iter().zip(&labels).filter(|(l, _)| l.from == at && l.to == at).map(|(_, text)| 60.0 + text.0);
        items.push(Item { node: Some(at), along, across, middle: 0.0, after: own.fold(0.0, f64::max) });
        rows[layer[at]].push(at);
    }
    // the items a link goes through, its ends too
    let mut ways: Vec<Vec<usize>> = Vec::new();
    let mut near: Vec<(usize, usize)> = Vec::new();
    for (at, link) in diagram.links.iter().enumerate() {
        let mut way = vec![link.from];
        if !back[at] && link.from != link.to {
            for row in &mut rows[layer[link.from] + 1..layer[link.to]] {
                row.push(items.len());
                way.push(items.len());
                items.push(Item { node: None, along: 0.0, across: labels[at].0, middle: 0.0, after: 0.0 });
            }
            way.push(link.to);
            near.extend(way.windows(2).map(|two| (two[0], two[1])));
        }
        ways.push(way);
    }

    order(&mut rows, &near, items.len());
    let gap = |a: &Item, b: &Item| {
        let free = if a.node.is_some() && b.node.is_some() { BESIDE } else { BESIDE / 2.0 };
        (a.across + b.across) / 2.0 + a.after + free * more
    };
    for row in &rows {
        for two in row.windows(2) {
            items[two[1]].middle = items[two[0]].middle + gap(&items[two[0]], &items[two[1]]);
        }
    }
    // Each layer goes to the middle of what it is linked to, down and up, until it settles.
    for round in 0..24 {
        let up = round % 2 == 1;
        for at in 0..deep {
            let row = &rows[if up { deep - 1 - at } else { at }];
            let wanted: Vec<f64> = row
                .iter()
                .map(|item| {
                    let of = near.iter().filter_map(|(a, b)| if up { (a == item).then_some(*b) } else { (b == item).then_some(*a) });
                    let linked: Vec<f64> = of.map(|other| items[other].middle).collect();
                    if linked.is_empty() { items[*item].middle } else { linked.iter().sum::<f64>() / linked.len() as f64 }
                })
                .collect();
            let apart: Vec<f64> = row.windows(2).map(|two| gap(&items[two[0]], &items[two[1]])).collect();
            for (item, place) in row.iter().zip(spread(&wanted, &apart)) {
                items[*item].middle = place;
            }
        }
    }
    for item in &mut items {
        item.middle = (item.middle / 10.0).round() * 10.0;
    }

    // where each layer begins and ends
    let mut bands: Vec<(f64, f64)> = Vec::new();
    for row in &rows {
        let begins = bands.last().map_or(0.0, |(_, end)| {
            let at = bands.len();
            let over = diagram.links.iter().enumerate().filter(|(_, l)| (layer[l.from] < at) != (layer[l.to] < at));
            let text = over.map(|(l, _)| labels[l].1).fold(0.0, f64::max);
            end + up(BETWEEN.max(text + 60.0) * more)
        });
        bands.push((begins, begins + row.iter().map(|item| items[*item].along).fold(0.0, f64::max)));
    }
    let shapes: Vec<Shape> = diagram
        .nodes
        .iter()
        .enumerate()
        .map(|(at, node)| {
            let (begins, ends) = bands[layer[at]];
            let (x, y) = turn((items[at].middle, f64::midpoint(begins, ends)));
            let (w, h) = sizes[at];
            Shape { node: at, turn: false, form: node.form, text: node.text.clone(), x: x - w / 2.0, y: y - h / 2.0, w, h }
        })
        .collect();

    let edge = |node: usize, way: f64| f64::midpoint(bands[layer[node]].0, bands[layer[node]].1) + way * items[node].along / 2.0;
    let mut outside = Outside::new(&rows, &items);
    let arrows = diagram.links.iter().enumerate().map(|(at, link)| {
        let points = if link.from == link.to {
            let (item, middle) = (&items[link.from], edge(link.from, 0.0));
            let quarter = item.along / 4.0;
            let side = item.middle + border(diagram.nodes[link.from].form, 0.5) * item.across / 2.0;
            let out = item.middle + item.across / 2.0 + 40.0 + labels[at].0 / 2.0;
            vec![(side, middle - quarter), (out, middle - quarter), (out, middle + quarter), (side, middle + quarter)]
        } else if back[at] {
            outside.way(link, labels[at].0, &layer, &bands, &items)
        } else {
            let same: Vec<usize> = (0..diagram.links.len()).filter(|l| (diagram.links[*l].from, diagram.links[*l].to) == (link.from, link.to)).collect();
            let mut points = vec![(items[link.from].middle, edge(link.from, 1.0))];
            for item in &ways[at][1..ways[at].len() - 1] {
                let (begins, ends) = bands[rows.iter().position(|row| row.contains(item)).unwrap_or(0)];
                points.extend([(items[*item].middle, begins), (items[*item].middle, ends)]);
            }
            points.push((items[link.to].middle, edge(link.to, -1.0)));
            if same.len() > 1 && points.len() == 2 {
                // two links between the same two: each goes its own way
                let room = same.iter().map(|l| labels[*l].0).fold(0.0, f64::max) + 40.0;
                let place = same.iter().position(|l| *l == at).unwrap_or(0) as f64 - (same.len() - 1) as f64 / 2.0;
                let (x, y) = middle_of(&points);
                points.insert(1, (x + place * room, y));
            }
            straight(points)
        };
        Arrow { from: link.from, to: link.to, points: points.into_iter().map(turn).collect(), text: link.text.clone(), head: true }
    });
    let arrows = arrows.collect();
    Placed { shapes, arrows, lines: Vec::new() }
}

/// How far the side of a shape is at `part` of the way from its middle to its end: 1 is all the way out.
fn border(form: Form, part: f64) -> f64 {
    match form {
        Form::Box => 1.0,
        Form::Diamond => 1.0 - part,
        Form::Ellipse => (1.0 - part * part).sqrt(),
    }
}

/// The same way with no point in the middle of a straight part.
fn straight(points: Vec<Point>) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for point in points {
        while let [.., a, b] = out[..]
            && ((b.0 - a.0) * (point.1 - a.1) - (b.1 - a.1) * (point.0 - a.0)).abs() < 1e-6
        {
            out.pop();
        }
        if out.last() != Some(&point) {
            out.push(point);
        }
    }
    out
}

/// Orders each layer so that few links cross, and keeps the order it was told in where it can.
fn order(rows: &mut [Vec<usize>], near: &[(usize, usize)], items: usize) {
    let crossings = |rows: &[Vec<usize>]| -> usize {
        let mut place = vec![0; items];
        rows.iter().for_each(|row| row.iter().enumerate().for_each(|(at, item)| place[*item] = at));
        let mut row_of = vec![0; items];
        rows.iter().enumerate().for_each(|(at, row)| row.iter().for_each(|item| row_of[*item] = at));
        near.iter()
            .enumerate()
            .map(|(at, (a, b))| {
                let rest = near[at + 1..].iter().filter(|(c, _)| row_of[*c] == row_of[*a]);
                rest.filter(|(c, d)| (place[*a] < place[*c] && place[*b] > place[*d]) || (place[*a] > place[*c] && place[*b] < place[*d])).count()
            })
            .sum()
    };
    let mut best = (crossings(rows), rows.to_vec());
    for round in 0..16 {
        let up = round % 2 == 1;
        for step in 1..rows.len() {
            let (at, by) = if up { (rows.len() - 1 - step, rows.len() - step) } else { (step, step - 1) };
            let place: BTreeMap<usize, usize> = rows[by].iter().enumerate().map(|(place, item)| (*item, place)).collect();
            let want = |item: &usize, now: usize| {
                let of = near.iter().filter_map(|(a, b)| if up { (a == item).then_some(b) } else { (b == item).then_some(a) });
                let linked: Vec<usize> = of.filter_map(|other| place.get(other).copied()).collect();
                if linked.is_empty() { now as f64 } else { linked.iter().sum::<usize>() as f64 / linked.len() as f64 }
            };
            let mut wanted: Vec<(f64, usize)> = rows[at].iter().enumerate().map(|(now, item)| (want(item, now), *item)).collect();
            wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
            rows[at] = wanted.into_iter().map(|(_, item)| item).collect();
        }
        let now = crossings(rows);
        if now < best.0 {
            best = (now, rows.to_vec());
        }
    }
    rows.clone_from_slice(&best.1);
}

/// The ways of the links that go against the flow: around all the rest, on one side or the other.
struct Outside {
    /// The first and the last item of each layer.
    ends: Vec<(usize, usize)>,
    left: f64,
    right: f64,
    /// How many already run between two layers, so that no two are on one line.
    many: f64,
}

impl Outside {
    fn new(rows: &[Vec<usize>], items: &[Item]) -> Self {
        let left = items.iter().map(|i| i.middle - i.across / 2.0).fold(f64::MAX, f64::min);
        let right = items.iter().map(|i| i.middle + i.across / 2.0 + i.after).fold(f64::MIN, f64::max);
        Self { ends: rows.iter().map(|row| (row[0], row[row.len() - 1])).collect(), left, right, many: 0.0 }
    }

    fn way(&mut self, link: &Link, text: f64, layer: &[usize], bands: &[(f64, f64)], items: &[Item]) -> Vec<Point> {
        let last = |node: usize, right: bool| {
            let (first, last) = self.ends[layer[node]];
            node == if right { last } else { first } && items[node].after == 0.0
        };
        let free = |right: bool| usize::from(last(link.from, right)) + usize::from(last(link.to, right));
        let to_right = free(true) >= free(false);
        let way = if to_right { 1.0 } else { -1.0 };
        let out = if to_right {
            self.right += 40.0 + text;
            self.right - text / 2.0
        } else {
            self.left -= 40.0 + text;
            self.left + text / 2.0
        };
        let side = |node: usize| {
            let (begins, ends) = bands[layer[node]];
            (items[node].middle + way * items[node].across / 2.0, f64::midpoint(begins, ends))
        };
        let (from, to) = (side(link.from), side(link.to));
        if free(to_right) == 2 {
            return vec![from, (out, from.1), (out, to.1), to];
        }
        // Something is beside one of them, so it goes between two layers and then out.
        let step = 16.0 + 8.0 * (self.many % 3.0);
        self.many += 1.0;
        let beside = |x: f64| x + way * step;
        let (below, above) = (bands[layer[link.from]].1 + step, bands[layer[link.to]].0 - step);
        vec![from, (beside(from.0), from.1), (beside(from.0), below), (out, below), (out, above), (beside(to.0), above), (beside(to.0), to.1), to]
    }
}

// ---- mind maps

/// From the middle to both sides. `None` when it is no tree, which is drawn as a flow.
fn mind(diagram: &Diagram, more: f64) -> Option<Placed> {
    struct Map<'a> {
        sizes: Vec<Point>,
        children: &'a [Vec<usize>],
        more: f64,
        places: Vec<Point>,
        columns: Vec<f64>,
        gaps: Vec<f64>,
    }
    impl Map<'_> {
        fn tall(&self, node: usize) -> f64 {
            self.tall_of(&self.children[node]).max(self.sizes[node].1)
        }

        fn tall_of(&self, nodes: &[usize]) -> f64 {
            nodes.iter().map(|n| self.tall(*n) + 30.0 * self.more).sum::<f64>() - if nodes.is_empty() { 0.0 } else { 30.0 * self.more }
        }

        /// Puts `nodes` under each other around `middle`, `deep` columns to one side.
        fn put(&mut self, nodes: &[usize], middle: f64, deep: usize, way: f64) {
            let mut top = middle - self.tall_of(nodes) / 2.0;
            let near: f64 = (0..deep).map(|at| self.columns[at] + self.gaps[at + 1]).sum::<f64>() - self.columns[0] / 2.0;
            for node in nodes {
                let tall = self.tall(*node);
                self.places[*node] = (way * (near + self.sizes[*node].0 / 2.0), top + tall / 2.0);
                let below = self.children[*node].clone();
                self.put(&below, top + tall / 2.0, deep + 1, way);
                top += tall + 30.0 * self.more;
            }
        }
    }

    let many = diagram.nodes.len();
    let root = (0..many).find(|n| !diagram.links.iter().any(|l| l.to == *n)).unwrap_or(0);
    let mut children = vec![Vec::new(); many];
    let mut depth = vec![usize::MAX; many];
    depth[root] = 0;
    let mut open = std::collections::VecDeque::from([root]);
    while let Some(node) = open.pop_front() {
        for link in &diagram.links {
            let other = if link.from == node { link.to } else if link.to == node { link.from } else { continue };
            if depth[other] == usize::MAX {
                depth[other] = depth[node] + 1;
                children[node].push(other);
                open.push_back(other);
            }
        }
    }
    if diagram.links.len() + 1 != many || depth.contains(&usize::MAX) {
        return None;
    }
    let sizes: Vec<Point> = diagram.nodes.iter().map(size).collect();
    let deep = depth.iter().max().map_or(0, |last| last + 1);
    let widest = |at: usize| (0..many).filter(|n| depth[*n] == at).map(|n| sizes[n].0).fold(0.0, f64::max);
    let text = |at: usize| diagram.links.iter().filter(|l| depth[l.from].max(depth[l.to]) == at).map(|l| label(&l.text).0).fold(0.0, f64::max);
    let mut map = Map {
        children: &children,
        more,
        places: vec![(0.0, 0.0); many],
        columns: (0..deep).map(widest).collect(),
        gaps: (0..=deep).map(|at| BETWEEN.max(text(at) + 60.0) * more).collect(),
        sizes,
    };
    // the first ones to the right, until the other half is as tall
    let all = map.tall_of(&children[root]);
    let mut right = Vec::new();
    while right.len() < children[root].len() && (right.is_empty() || map.tall_of(&right) < all / 2.0 - 1.0) {
        right.push(children[root][right.len()]);
    }
    let left = children[root][right.len()..].to_vec();
    map.put(&right, 0.0, 1, 1.0);
    map.put(&left, 0.0, 1, -1.0);

    let shapes: Vec<Shape> = diagram
        .nodes
        .iter()
        .enumerate()
        .map(|(at, node)| {
            let ((x, y), (w, h)) = (map.places[at], map.sizes[at]);
            Shape { node: at, turn: false, form: node.form, text: node.text.clone(), x: x - w / 2.0, y: y - h / 2.0, w, h }
        })
        .collect();
    let arrow = |link: &Link| {
        let (from, to) = (&shapes[link.from], &shapes[link.to]);
        let way = if from.middle().0 < to.middle().0 { 1.0 } else { -1.0 };
        let points = vec![(from.middle().0 + way * from.w / 2.0, from.middle().1), (to.middle().0 - way * to.w / 2.0, to.middle().1)];
        Arrow { from: link.from, to: link.to, points, text: link.text.clone(), head: false }
    };
    let arrows = diagram.links.iter().map(arrow).collect();
    Some(Placed { shapes, arrows, lines: Vec::new() })
}

// ---- sequences

/// Everyone in a row, and the messages below, one under the other. An arrow of Excalidraw does not hold
/// on to a line, so each message goes from one small box on a line to another.
fn sequence(diagram: &Diagram, more: f64) -> Placed {
    const BOX: Point = (10.0, 30.0);
    let mut sizes: Vec<Point> = diagram.nodes.iter().map(size).collect();
    let tall = sizes.iter().map(|s| s.1).fold(0.0, f64::max);
    sizes.iter_mut().for_each(|s| s.1 = tall);
    let mut apart: Vec<f64> = sizes.windows(2).map(|two| (two[0].0 + two[1].0) / 2.0 + BESIDE * more).collect();
    let own = |text: &str| 30.0 + label(text).0;
    for link in &diagram.links {
        let (from, to) = (link.from.min(link.to), link.from.max(link.to));
        if from == to {
            if let Some(next) = apart.get_mut(from) {
                *next = next.max(own(&link.text) + 60.0);
            }
            continue;
        }
        let short = label(&link.text).0 + 60.0 - apart[from..to].iter().sum::<f64>();
        if short > 0.0 {
            apart[from..to].iter_mut().for_each(|gap| *gap += short / (to - from) as f64);
        }
    }
    let mut middles = vec![0.0];
    for gap in &apart {
        middles.push(((middles[middles.len() - 1] + gap) / 10.0).ceil() * 10.0);
    }
    let mut shapes: Vec<Shape> = diagram
        .nodes
        .iter()
        .enumerate()
        .map(|(at, node)| {
            let (w, h) = sizes[at];
            Shape { node: at, turn: false, form: node.form, text: node.text.clone(), x: middles[at] - w / 2.0, y: 0.0, w, h }
        })
        .collect();
    let mut arrows = Vec::new();
    let mut y = tall + 50.0;
    for link in &diagram.links {
        let half = label(&link.text).1.max(BOX.1) / 2.0;
        y += half;
        let turn = |node: usize, y: f64| Shape {
            node, turn: true, form: Form::Box, text: String::new(), x: middles[node] - BOX.0 / 2.0, y: y - BOX.1 / 2.0, w: BOX.0, h: BOX.1,
        };
        let (from, to) = (shapes.len(), shapes.len() + 1);
        let points = if link.from == link.to {
            let below = y + 50.0;
            shapes.extend([turn(link.from, y), turn(link.to, below)]);
            let (side, out) = (middles[link.from] + BOX.0 / 2.0, middles[link.from] + own(&link.text) - label(&link.text).0 / 2.0);
            let points = vec![(side, y), (out, y), (out, below), (side, below)];
            y = below;
            points
        } else {
            shapes.extend([turn(link.from, y), turn(link.to, y)]);
            let way = if link.from < link.to { BOX.0 / 2.0 } else { -BOX.0 / 2.0 };
            vec![(middles[link.from] + way, y), (middles[link.to] - way, y)]
        };
        arrows.push(Arrow { from, to, points, text: link.text.clone(), head: true });
        y += half + 25.0 * more;
    }
    let lines = middles.iter().map(|x| (*x, tall, y + 20.0)).collect();
    Placed { shapes, arrows, lines }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn told(v: Value) -> Diagram {
        read(&v).unwrap_or_else(|err| panic!("{err}: {v}"))
    }

    /// What must hold for every drawing, whatever is over what.
    fn check(diagram: &Diagram, placed: &Placed) {
        assert_eq!(placed.shapes.iter().filter(|s| !s.turn).map(|s| (s.node, s.text.as_str())).collect::<Vec<_>>(), diagram.nodes.iter().enumerate().map(|(at, n)| (at, n.text.as_str())).collect::<Vec<_>>());
        assert_eq!(placed.arrows.len(), diagram.links.len());
        for (arrow, link) in placed.arrows.iter().zip(&diagram.links) {
            let (from, to) = (&placed.shapes[arrow.from], &placed.shapes[arrow.to]);
            assert_eq!((from.node, to.node, &arrow.text), (link.from, link.to, &link.text));
            assert!(arrow.points.len() >= 2);
            for (shape, (x, y)) in [(from, arrow.points[0]), (to, arrow.points[arrow.points.len() - 1])] {
                // on its border: 0 is the middle and 1 the end, on each way
                let (middle_x, middle_y) = shape.middle();
                let (dx, dy) = ((x - middle_x).abs() / (shape.w / 2.0), (y - middle_y).abs() / (shape.h / 2.0));
                let far = match shape.form {
                    Form::Box => dx.max(dy),
                    Form::Diamond => dx + dy,
                    Form::Ellipse => dx.hypot(dy),
                };
                assert!((far - 1.0).abs() < 0.01, "{far} {shape:?} {x},{y}");
            }
        }
        for shape in placed.shapes.iter().filter(|s| !s.turn) {
            // the room Excalidraw gives a text in each shape
            let part = match shape.form {
                Form::Box => 1.0,
                Form::Diamond => 0.5,
                Form::Ellipse => std::f64::consts::FRAC_1_SQRT_2,
            };
            let (w, h) = ((shape.w * part).round() - PADDING, (shape.h * part).round() - PADDING);
            let (longest, all) = room(&shape.text, w);
            assert!(longest <= w && all <= h, "{shape:?}: {longest}x{all} in {w}x{h}");
            assert!(shape.x >= 0.0 && shape.y >= 0.0);
        }
    }

    fn tidy(v: Value) -> Placed {
        let diagram = told(v);
        let placed = place(&diagram);
        check(&diagram, &placed);
        assert_eq!(faults(&placed), Vec::<String>::new(), "{placed:#?}");
        placed
    }

    pub(crate) fn cases() -> Vec<(&'static str, Value)> {
        vec![
            ("one", json!({ "nodes": [{ "id": 1, "text": "Olá, coração" }] })),
            ("two", json!({ "direction": "right", "nodes": [{ "id": "a", "text": "Início" }, { "id": "b", "text": "Fim" }], "links": [{ "from": "a", "to": "b" }] })),
            ("decision", json!({ "kind": "flow",
                "nodes": [{ "id": "a", "text": "Recebe o pedido" }, { "id": "b", "text": "Tem estoque?", "shape": "diamond" }, { "id": "c", "text": "Separa e envia" }, { "id": "d", "text": "Avisa o cliente" }, { "id": "e", "text": "Fim", "shape": "ellipse" }],
                "links": [{ "from": "a", "to": "b" }, { "from": "b", "to": "c", "text": "sim" }, { "from": "b", "to": "d", "text": "não" }, { "from": "c", "to": "e" }, { "from": "d", "to": "e" }] })),
            ("again", json!({
                "nodes": [{ "id": "a", "text": "Digita a senha" }, { "id": "b", "text": "Está certa?", "shape": "diamond" }, { "id": "c", "text": "Entra" }],
                "links": [{ "from": "a", "to": "b" }, { "from": "b", "to": "c", "text": "sim" }, { "from": "b", "to": "a", "text": "não, tenta de novo" }] })),
            ("system", json!({ "direction": "right",
                "nodes": [{ "id": "n", "text": "Navegador" }, { "id": "a", "text": "API" }, { "id": "b", "text": "Banco", "shape": "ellipse" }, { "id": "f", "text": "Fila" }],
                "links": [{ "from": "n", "to": "a", "text": "HTTPS" }, { "from": "a", "to": "b", "text": "SQL" }, { "from": "a", "to": "f", "text": "publica" }] })),
            ("tree", json!({ "kind": "tree",
                "nodes": [{ "id": 0, "text": "Diretoria" }, { "id": 1, "text": "Financeiro" }, { "id": 2, "text": "Operações" }, { "id": 3, "text": "Contas a pagar" }, { "id": 4, "text": "Contas a receber" }, { "id": 5, "text": "Suporte" }, { "id": 6, "text": "Implantação" }],
                "links": [{ "from": 0, "to": 1 }, { "from": 0, "to": 2 }, { "from": 1, "to": 3 }, { "from": 1, "to": 4 }, { "from": 2, "to": 5 }, { "from": 2, "to": 6 }] })),
            ("mind", json!({ "kind": "mind",
                "nodes": [{ "id": "v", "text": "Viagem", "shape": "ellipse" }, { "id": 1, "text": "Passagens" }, { "id": 2, "text": "Hotel" }, { "id": 3, "text": "Passeios" }, { "id": 4, "text": "Orçamento" }, { "id": 5, "text": "Museu" }, { "id": 6, "text": "Praia" }, { "id": 7, "text": "Café da manhã" }],
                "links": [{ "from": "v", "to": 1 }, { "from": "v", "to": 2 }, { "from": "v", "to": 3 }, { "from": "v", "to": 4 }, { "from": 3, "to": 5 }, { "from": 3, "to": 6 }, { "from": 2, "to": 7 }] })),
            ("sequence", json!({ "kind": "sequence",
                "nodes": [{ "id": "u", "text": "Usuário" }, { "id": "s", "text": "Servidor" }, { "id": "b", "text": "Banco de dados" }],
                "links": [{ "from": "u", "to": "s", "text": "faz login" }, { "from": "s", "to": "s", "text": "confere a senha" }, { "from": "s", "to": "b", "text": "busca o perfil" }, { "from": "b", "to": "s", "text": "perfil" }, { "from": "s", "to": "u", "text": "entrou" }] })),
            // wider than a window of 1280 at 100%
            ("big", json!({ "kind": "tree",
                "nodes": (0..13).map(|n| json!({ "id": n, "text": if n == 0 { "Prefeitura".to_string() } else if n < 4 { format!("Secretaria {n}") } else { format!("Departamento {n}") } })).collect::<Vec<_>>(),
                "links": (1..13).map(|n| json!({ "from": if n < 4 { 0 } else { (n - 1) / 3 }, "to": n })).collect::<Vec<_>>() })),
        ]
    }

    #[test]
    fn the_common_diagrams_come_out_tidy() {
        for (name, v) in cases() {
            let placed = tidy(v);
            println!("{name}: {} shapes", placed.shapes.len());
        }
    }

    #[test]
    fn steps_go_down_in_a_straight_line_and_a_system_to_the_right() {
        let steps = tidy(json!({ "nodes": [{ "id": 1, "text": "Um" }, { "id": 2, "text": "Dois é bem mais comprido" }, { "id": 3, "text": "Três" }], "links": [{ "from": 1, "to": 2 }, { "from": 2, "to": 3 }] }));
        let middles: Vec<Point> = steps.shapes.iter().map(Shape::middle).collect();
        assert!(middles.windows(2).all(|two| two[0].0 == two[1].0 && two[0].1 < two[1].1), "{middles:?}");
        let gaps: Vec<f64> = steps.shapes.windows(2).map(|two| two[1].y - two[0].y - two[0].h).collect();
        assert_eq!(gaps, [80.0, 80.0]);
        let system = tidy(cases().into_iter().find(|(name, _)| *name == "system").unwrap().1);
        let x: Vec<f64> = system.shapes.iter().map(|s| s.middle().0).collect();
        assert!(x[0] < x[1] && x[1] < x[2] && x[2] == x[3], "{x:?}");
        assert_eq!(system.shapes[2].h, system.shapes[2].h.round());
    }

    #[test]
    fn a_link_against_the_flow_goes_around() {
        let placed = tidy(cases().into_iter().find(|(name, _)| *name == "again").unwrap().1);
        assert!(placed.shapes[0].y < placed.shapes[1].y && placed.shapes[1].y < placed.shapes[2].y);
        assert_eq!(placed.arrows[2].points.len(), 4);
        // to itself, and there and back
        tidy(json!({ "nodes": [{ "id": 1, "text": "A" }, { "id": 2, "text": "B" }, { "id": 3, "text": "C", "shape": "diamond" }], "links": [{ "from": 1, "to": 1, "text": "repete" }, { "from": 1, "to": 2 }, { "from": 1, "to": 3 }, { "from": 2, "to": 1 }, { "from": 3, "to": 3 }] }));
        tidy(json!({ "nodes": [{ "id": 1, "text": "A" }, { "id": 2, "text": "B" }], "links": [{ "from": 1, "to": 2, "text": "pede" }, { "from": 1, "to": 2, "text": "cancela" }] }));
    }

    #[test]
    fn a_long_text_is_whole_in_its_shape() {
        for form in ["box", "diamond", "ellipse"] {
            for text in ["Verificar se o cliente já tem cadastro no sistema e, se não tiver, criar um novo", "Otorrinolaringologistaotorrinolaringologista", "linha um\nlinha dois\n\nlinha quatro", "日本語のテキスト", "WWWWWWWWWWWWWWWWWWWWWWWW WWWWWWWWWWWWWWW"] {
                tidy(json!({ "nodes": [{ "id": 1, "text": text, "shape": form }, { "id": 2, "text": "Fim" }], "links": [{ "from": 1, "to": 2, "text": text }] }));
            }
        }
    }

    #[test]
    fn what_a_model_may_send_wrong_is_refused_with_the_reason() {
        let long = "a".repeat(LONGEST_TEXT + 1);
        let many: Vec<Value> = (0..=MOST_NODES).map(|id| json!({ "id": id, "text": "x" })).collect();
        for (v, why) in [
            (json!(null), "no shapes"),
            (json!("flowchart TD; A-->B"), "no shapes"),
            (json!([1, 2]), "no shapes"),
            (json!({ "nodes": [] }), "no shapes"),
            (json!({ "nodes": {} }), "no shapes"),
            (json!({ "nodes": many }), "more than 60"),
            (json!({ "nodes": ["Início"] }), "shape 1 has no `id`"),
            (json!({ "nodes": [{ "text": "x" }] }), "shape 1 has no `id`"),
            (json!({ "nodes": [{ "id": "a" }] }), "shape a has no `text`"),
            (json!({ "nodes": [{ "id": "a", "text": " \n " }] }), "shape a has no `text`"),
            (json!({ "nodes": [{ "id": "a", "text": ["x"] }] }), "is not a text"),
            (json!({ "nodes": [{ "id": "a", "text": long }] }), "more than 200"),
            (json!({ "nodes": [{ "id": "a", "text": "x" }, { "id": "a", "text": "y" }] }), "two shapes have the id a"),
            (json!({ "nodes": [{ "id": "a", "text": "x", "shape": "star" }] }), "`shape` is"),
            (json!({ "kind": "gantt", "nodes": [{ "id": "a", "text": "x" }] }), "`kind` is"),
            (json!({ "kind": 3, "nodes": [{ "id": "a", "text": "x" }] }), "`kind` is"),
            (json!({ "direction": "up", "nodes": [{ "id": "a", "text": "x" }] }), "`direction` is"),
            (json!({ "nodes": [{ "id": "a", "text": "x" }], "links": "a->b" }), "`links` is not a list"),
            (json!({ "nodes": [{ "id": "a", "text": "x" }], "links": [{ "from": "a", "to": "b" }] }), "no shape has that id"),
            (json!({ "nodes": [{ "id": "a", "text": "x" }], "links": [{ "from": "a" }] }), "link 1 has no `to`"),
            (json!({ "nodes": [{ "id": "a", "text": "x" }], "links": [null] }), "link 1 has no `from`"),
            (json!({ "nodes": [{ "id": "a", "text": "x" }], "links": [{ "from": "a", "to": "a", "text": {} }] }), "is not a text"),
        ] {
            let err = read(&v).unwrap_err();
            assert!(err.contains(why), "{err:?} is not about {why:?}: {v}");
        }
        // a number is an id too, the same arrow twice is one, and a text is told as it was written
        let ok = told(json!({ "nodes": [{ "id": 1, "text": " Não é \"só\" isso → 100% " }, { "id": "2", "text": "B" }], "links": [{ "from": "1", "to": 2 }, { "from": 1, "to": 2, "text": "" }] }));
        assert_eq!((ok.nodes[0].text.as_str(), ok.links.len()), ("Não é \"só\" isso → 100%", 1));
    }

    /// The same numbers each time.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % sides as u64) as usize
        }
    }

    #[test]
    fn any_diagram_is_whole_and_has_no_shape_over_another() {
        let words = ["Início", "Conferir o pagamento", "API", "Sim", "Enviar a nota fiscal por e-mail ao cliente", "Não", "Banco de dados"];
        let mut dice = Dice(0x2545_F491_4F6C_DD1D);
        let (mut drawn, mut untidy) = (0, Vec::new());
        for round in 0..600 {
            let many = 2 + dice.roll(11);
            let nodes: Vec<Value> = (0..many).map(|id| json!({ "id": id, "text": words[dice.roll(words.len())], "shape": (["box", "box", "box", "diamond", "ellipse"][dice.roll(5)]) })).collect();
            // a tree, and a few links more in any direction
            let mut links: Vec<Value> = (1..many).map(|to| json!({ "from": dice.roll(to), "to": to, "text": (["", "", "sim", "não"][dice.roll(4)]) })).collect();
            links.extend((0..dice.roll(4)).map(|_| json!({ "from": dice.roll(many), "to": dice.roll(many) })));
            let v = json!({ "kind": (["flow", "tree", "mind", "sequence"][dice.roll(4)]), "direction": (["down", "right"][dice.roll(2)]), "nodes": nodes, "links": links });
            let diagram = told(v.clone());
            let placed = place(&diagram);
            check(&diagram, &placed);
            let found = faults(&placed);
            assert!(!found.iter().any(|f| f.starts_with("shape")), "{round}: {found:?} {v}");
            drawn += 1;
            if !found.is_empty() {
                untidy.push(format!("{round} {} {}: {found:?}", v["kind"], many));
            }
        }
        println!("{} of {drawn} are not tidy", untidy.len());
        untidy.iter().take(12).for_each(|u| println!("{u}"));
        assert!(untidy.len() * 20 <= drawn, "{} of {drawn}", untidy.len());
    }

    #[test]
    #[ignore = "draws the common diagrams for somebody to look at"]
    fn draw() {
        let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;");
        for (name, v) in cases() {
            let p = place(&told(v));
            let mut out = String::new();
            for (x, a, b) in &p.lines {
                out += &format!("<path d='M{x} {a}V{b}' stroke-dasharray='6' stroke='gray'/>");
            }
            for s in &p.shapes {
                let (x, y) = s.middle();
                out += &match s.form {
                    Form::Box => format!("<rect x='{}' y='{}' width='{}' height='{}'/>", s.x, s.y, s.w, s.h),
                    Form::Ellipse => format!("<ellipse cx='{x}' cy='{y}' rx='{}' ry='{}'/>", s.w / 2.0, s.h / 2.0),
                    Form::Diamond => format!("<path d='M{x} {}L{} {y}L{x} {}L{} {y}Z'/>", s.y, s.x + s.w, s.y + s.h, s.x),
                };
                out += &format!("<text x='{x}' y='{}'>{}</text>", y + 6.0, esc(&s.text));
            }
            for a in &p.arrows {
                let d: Vec<String> = a.points.iter().map(|(x, y)| format!("{x} {y}")).collect();
                out += &format!("<path d='M{}' marker-end='url(#h)'/>", d.join("L"));
                if let Some(r) = label_of(a) {
                    out += &format!("<rect x='{}' y='{}' width='{}' height='{}' stroke='none'/><text x='{}' y='{}'>{}</text>", r.x, r.y, r.w, r.h, r.x + r.w / 2.0, r.y + r.h / 2.0 + 6.0, esc(&a.text));
                }
            }
            println!("SVG {name} <svg xmlns='http://www.w3.org/2000/svg' viewBox='-20 -20 1100 760' width='1100' height='760'><style>rect,path,ellipse{{fill:white;stroke:black;stroke-width:2}}path[marker-end]{{fill:none}}text{{font:18px sans-serif;text-anchor:middle}}</style><marker id='h' orient='auto' refX='9' refY='5' markerWidth='10' markerHeight='10' markerUnits='userSpaceOnUse'><path d='M0 0L10 5L0 10z' style='fill:black'/></marker>{out}</svg>");
        }
    }
}
