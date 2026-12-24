// SPDX-License-Identifier: GPL-3.0-or-later
//! The answer of the model, line by line, as things to do.

use std::collections::BTreeMap;

use crate::scene::{self, Part};
use serde_json::{Value, json};

use crate::commands::{self, Command, Elements, GRID, LineParser, PIXELS, Parsed, Rejected, THINK_CLOSE, THINK_OPEN};
use crate::keys;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// What a line says to do. The points are the ones the model wrote: who does it knows the screen.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    Move { x: i64, y: i64 },
    /// `double` is a click with a count of 2.
    Click { x: i64, y: i64, button: Button, count: u8 },
    Drag { x1: i64, y1: i64, x2: i64, y2: i64 },
    /// One drag through all the points, two or more, in their order: the button goes down at the first and up at the last.
    Path { points: Vec<(i64, i64)> },
    /// A positive `dy` goes down the page.
    Scroll { x: i64, y: i64, dx: i64, dy: i64 },
    /// `type "oi"`, or at a speed in words per minute: `type 80wpm "oi"`.
    Type { text: String, wpm: Option<u16> },
    /// The keys go by names of `lume_dive_core::keys`, the modifiers first.
    Press { keys: Vec<String> },
    PressItem { item: i64 },
    TypeItem { item: i64, text: String, wpm: Option<u16> },
    FocusItem { item: i64 },
    Hold { key: String },
    Release { key: String },
    HoldMouse { button: Button },
    /// Whichever button is held.
    ReleaseMouse,
    ReleaseAll,
    Wait { ms: u64 },
    Say { text: String },
    Note { text: String },
    /// An app, a folder or an address, as it was written. Nothing here says that it may be opened.
    Open { what: String },
    Done { text: String },
    /// A line of a drawing, see [`crate::scene`].
    Draw(Part),
    /// An act on the system: its name, and its values in the order of the line.
    Sys { name: String, fields: Vec<String> },
}

/// A line that is something to do. `said` is how the model wrote it, `index` which one it is of this answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub act: Act,
    pub said: String,
    pub index: usize,
}

/// A line that was meant as a command and is not one. `why` is for the model, in English.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bad {
    pub said: String,
    pub why: String,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Act(Line),
    Bad(Bad),
}

/// How the answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The model said all: the last line counts, also without its line break.
    Whole,
    /// The answer was cut short: a line that had not ended is not done.
    Cut,
}

const CUT: &str = "the reply was cut off inside this line, so it did not run. Write it again";

/// Takes the answer in pieces and gives back each line as soon as it ends.
#[derive(Debug, Clone)]
pub struct Reader {
    lines: LineParser,
    /// How high the free area of a drawing is, when this answer may be one.
    height: Option<f64>,
    /// Between `scene` and `end`.
    draws: bool,
}

impl Reader {
    /// The points are on the grid of 0 to 1000.
    pub fn grid() -> Self {
        Self::pixels(GRID + 1, GRID + 1)
    }

    /// The points are the ones of an image of this size.
    pub fn pixels(width: i64, height: i64) -> Self {
        // It turns down only a space that it does not know, and this is one of its own.
        let lines = LineParser::new(Some(width), Some(height), PIXELS, None, true).expect("pixels is a space it knows");
        Self { lines, height: None, draws: false }
    }

    /// The numbered items the model was shown in this turn, and whether each is enabled. Without them no `#N` is taken.
    pub fn items(&mut self, items: impl IntoIterator<Item = (i64, bool)>) {
        let items: BTreeMap<_, _> = items.into_iter().map(|(item, enabled)| (item, json!({ "enabled": enabled }))).collect();
        self.lines.elements = Some(Elements { table: Value::Null, items });
    }

    /// The answer may be a drawing, in a free area of this height, see [`crate::scene::Area::height`]. Without it `scene` is no command.
    pub fn draws(&mut self, height: f64) {
        self.height = Some(height);
    }

    pub fn feed(&mut self, piece: &str) -> Vec<Read> {
        if self.height.is_none() {
            return self.lines.feed(piece).into_iter().map(read).collect();
        }
        // Line by line, for one of a drawing is prose to the others, and the order of all of them counts.
        piece.split_inclusive('\n').flat_map(|piece| self.line(piece)).collect()
    }

    fn line(&mut self, piece: &str) -> Vec<Read> {
        let before = self.lines.prose.len();
        let out: Vec<_> = self.lines.feed(piece).into_iter().map(read).collect();
        if out.is_empty() { self.drawn(before).into_iter().collect() } else { out }
    }

    /// The last line of prose, when it is one of a drawing. There were `before` of them.
    fn drawn(&mut self, before: usize) -> Option<Read> {
        let height = self.height?;
        let said = self.lines.prose.get(before)?.replace(['“', '”', '„'], "\"");
        let found = if self.draws { scene::part(&said, height).or_else(|| scene::begins(&said)).or_else(|| scene::invented(&said)) } else { scene::begins(&said) }?;
        self.lines.prose.pop();
        let index = index(self.lines.count);
        self.lines.count += 1;
        Some(match found {
            Ok(part) => {
                match part {
                    Part::Scene(_) => self.draws = true,
                    Part::End => self.draws = false,
                    _ => {}
                }
                Read::Act(Line { act: Act::Draw(part), said, index })
            }
            Err(why) => Read::Bad(Bad { said, why, index }),
        })
    }

    /// The end of the answer. After it the reader takes another one.
    pub fn end(&mut self, ending: Ending) -> Vec<Read> {
        let mut cut = String::new();
        if ending == Ending::Cut {
            let open = std::mem::take(&mut self.lines.buffer);
            let thinks = self.lines.thinking || open.trim_start().starts_with(THINK_OPEN);
            cut = match open.rfind(THINK_CLOSE) {
                Some(at) if thinks => open[at + THINK_CLOSE.len()..].into(),
                None if thinks => String::new(),
                _ => open.clone(),
            };
            self.lines.thinking = thinks && !open.contains(THINK_CLOSE);
        }
        let before = self.lines.prose.len();
        let mut out: Vec<_> = self.lines.flush().into_iter().map(read).collect();
        if out.is_empty() {
            out.extend(self.drawn(before));
        }
        self.draws = false;
        if !cut.trim().is_empty() {
            out.push(Read::Bad(Bad { said: cut.trim().into(), why: CUT.into(), index: index(self.lines.count) }));
        }
        self.lines.count = 0;
        self.lines.in_fence = false;
        out
    }

    /// The lines that were no command.
    pub fn prose(&self) -> &[String] {
        &self.lines.prose
    }
}

fn index(count: i64) -> usize {
    usize::try_from(count).unwrap_or(0)
}

fn read(parsed: Parsed) -> Read {
    match parsed {
        Parsed::Command(command) => {
            let (said, index) = (command.as_written().to_string(), index(command.index));
            match act(&command) {
                Ok(act) => Read::Act(Line { act, said, index }),
                Err(why) => Read::Bad(Bad { said, why, index }),
            }
        }
        Parsed::Rejected(Rejected { raw, reason, index: at }) => Read::Bad(Bad { said: raw, why: reason, index: index(at) }),
    }
}

fn act(command: &Command) -> Result<Act, String> {
    let int = |name: &str| command.int(name);
    let str = |name: &str| command.args.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
    let list = |name: &str| -> Vec<String> {
        let values = command.args.get(name).and_then(Value::as_array).into_iter().flatten();
        values.filter_map(Value::as_str).map(str::to_string).collect()
    };
    let button = || match str("button").as_str() {
        "right" => Button::Right,
        "middle" => Button::Middle,
        _ => Button::Left,
    };
    let key = |key: &str| keys::on_linux(key).map(str::to_string).ok_or_else(|| format!("there is no {key} key here"));
    let wpm = || command.args.get("wpm").and_then(Value::as_u64).and_then(|wpm| u16::try_from(wpm).ok());
    let holds = command.verb == "hold";
    Ok(match command.verb.as_str() {
        "move" => Act::Move { x: int("x"), y: int("y") },
        "click" => Act::Click { x: int("x"), y: int("y"), button: button(), count: u8::try_from(int("count")).unwrap_or(1) },
        "double" => Act::Click { x: int("x"), y: int("y"), button: Button::Left, count: 2 },
        "drag" => Act::Drag { x1: int("x1"), y1: int("y1"), x2: int("x2"), y2: int("y2") },
        "path" => Act::Path { points: commands::points(&command.args).iter().map(|[x, y]| (*x, *y)).collect() },
        "scroll" => Act::Scroll { x: int("x"), y: int("y"), dx: int("dx"), dy: int("dy") },
        "type" => Act::Type { text: str("text"), wpm: wpm() },
        "press" => Act::Press { keys: list("keys").iter().map(|k| key(k)).collect::<Result<_, _>>()? },
        "el_press" => Act::PressItem { item: int("el") },
        "el_type" => Act::TypeItem { item: int("el"), text: str("text"), wpm: wpm() },
        "el_focus" => Act::FocusItem { item: int("el") },
        "hold" | "release" => match (str("key").as_str(), holds) {
            ("mouse", true) => Act::HoldMouse { button: button() },
            ("mouse", false) => Act::ReleaseMouse,
            ("all", false) => Act::ReleaseAll,
            (name, true) => Act::Hold { key: key(name)? },
            (name, false) => Act::Release { key: key(name)? },
        },
        "wait" => Act::Wait { ms: u64::try_from(int("ms")).unwrap_or(0) },
        "say" => Act::Say { text: str("text") },
        "note" => Act::Note { text: str("text") },
        "open" => Act::Open { what: str("text") },
        "done" => Act::Done { text: str("text") },
        "sys" => Act::Sys { name: str("name"), fields: list("fields") },
        other => return Err(format!("{other} is not a command here")),
    })
}
