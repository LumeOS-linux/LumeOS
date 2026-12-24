// SPDX-License-Identifier: GPL-3.0-or-later
//! A drawing in one answer: the model says what is where (`lume_dive_lines::scene`), the catalogue turns it into simple shapes, and the
//! hands draw them while the model still writes. Whether they came out is told by a picture of the screen, without a model.
//!
//! The picture proves that a shape is there, and not that the drawing is good. What it cannot tell is never taken for right.

use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbImage;
use lume_dive_lines::figuras;
use lume_dive_lines::scene::{Area, Color, Hue, Kind, Paint, Part, Point, Rect, Shape, Size};
use serde_json::json;
use tokio::sync::Mutex;

use crate::capture::{CapturedFrame, capture_screen};
use crate::daemon::{SharedState, refresh_windows};
use crate::direct::open_eyed;
use crate::lapis::{Lapis, Missed};
use crate::scene::Scene;
use crate::trace;

/// So many shapes in a row that do not go out: the hands do not work here.
const GIVES_UP: usize = 4;
/// Two colours that are nearer than this are taken for one. A picture comes as a JPEG.
const ALIKE: f64 = 48.0;
/// The line around a shape is this wide at most, in points of the screen, with what a picture blurs.
const EDGE: f64 = 6.0;
/// A thing as wide as this part of the area belongs to the background, as long as nothing smaller came before it.
const WIDE: f64 = 0.6;
/// Under its bar an app may show a line of help, this high, until a tool is chosen.
const HELP: f64 = 40.0;
/// So many shapes at most are taken off for one that is missing under them.
const MOST_OFF: usize = 6;
/// Once the repairs took this long, nothing more is taken off, and the user reads what is missing.
const REPAIRS: Duration = Duration::from_secs(6);
const INK: Color = Color::new(Hue::Black, 3);

/// Who draws.
pub(crate) enum Hand {
    Lapis(Lapis),
    #[cfg(test)]
    Fake(tests::Fake),
}

impl Hand {
    /// Only looks: nothing goes out to the app.
    async fn sees(shared: &Arc<Mutex<SharedState>>, scene: Option<Arc<Scene>>) -> Option<Self> {
        #[cfg(test)]
        if let Some(fake) = tests::FAKE.take() {
            return Some(Self::Fake(fake));
        }
        Lapis::sees(shared, scene?).await.map(Self::Lapis)
    }

    async fn ready(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        match self {
            Self::Lapis(lapis) => lapis.ready(shared).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.ready(),
        }
    }

    async fn area(&self, shared: &Arc<Mutex<SharedState>>) -> Area {
        match self {
            Self::Lapis(lapis) => lapis.area(shared).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.area(),
        }
    }

    fn welcomes(&self, area: &Area) -> bool {
        match self {
            Self::Lapis(lapis) => lapis.welcomes(area),
            #[cfg(test)]
            Self::Fake(fake) => fake.welcome,
        }
    }

    fn letter(&self, size: Size) -> f64 {
        match self {
            Self::Lapis(lapis) => lapis.letter(size),
            #[cfg(test)]
            Self::Fake(_) => if size == Size::Title { 28.0 } else { 20.0 },
        }
    }

    async fn draw(&mut self, shared: &Arc<Mutex<SharedState>>, shape: &Shape, area: &Area) -> Result<(), Missed> {
        match self {
            Self::Lapis(lapis) => lapis.draw(shared, shape, area).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.draw(shape, area),
        }
    }

    /// Takes off the shape that is in front at this point of the screen.
    async fn removes(&mut self, shared: &Arc<Mutex<SharedState>>, at: Point) -> Result<(), Missed> {
        match self {
            Self::Lapis(lapis) => lapis.removes(shared, at).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.removes(at),
        }
    }

    /// Brings back what [`Self::removes`] took off right before.
    async fn restores(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        match self {
            Self::Lapis(lapis) => lapis.restores(shared).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.restores(),
        }
    }

    async fn undo(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        match self {
            Self::Lapis(lapis) => lapis.undo(shared).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.undo(),
        }
    }

    async fn ends(&mut self, shared: &Arc<Mutex<SharedState>>) {
        match self {
            Self::Lapis(lapis) => lapis.ends(shared).await,
            #[cfg(test)]
            Self::Fake(_) => tests::DREW.with_borrow_mut(|drew| drew.push("left".into())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sight {
    Right,
    Wrong,
    /// Nothing there proves it, one way or the other.
    Unknown,
}

/// What became of a shape in the hands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Went {
    /// They sent all of it, which does not tell that the app got it.
    Out,
    /// Surely nothing of it.
    Nothing,
    InPart,
}

/// One shape of the plan, in the order in which it was to be drawn.
#[derive(Debug, Clone)]
struct Planned {
    shape: Shape,
    /// The same in points of the screen.
    there: Shape,
    /// Which line of the scene it belongs to.
    line: usize,
    went: Went,
    /// How many shapes the hands had drawn before it: an undo takes back the one with the most.
    nth: usize,
    sight: Sight,
    /// Whether something of it is on the board. `None`: nobody knows. Nothing is drawn again that may be there, or it would be twice.
    there_is: Option<bool>,
}

impl Planned {
    fn is_gone(&self) -> bool {
        self.there_is == Some(false)
    }

    fn is_missing(&self) -> bool {
        self.sight == Sight::Wrong && self.is_gone()
    }

    fn covers(&self) -> bool {
        matches!(self.shape, Shape::Ellipse { .. } | Shape::Rectangle { .. } | Shape::Polygon { .. })
    }
}

/// One line of the scene.
#[derive(Debug, Clone)]
struct Line {
    said: String,
    /// What the user reads when it is missing.
    name: String,
    /// Where it was to be, in units of the scene. `None`: it does not say.
    at: Option<Rect>,
}

/// One drawing, from the picture before it to the one at its end.
pub(crate) struct Cena {
    hand: Hand,
    area: Area,
    before: Option<Photo>,
    /// The last picture of it.
    now: Option<Photo>,
    /// That one shows something that is not of this drawing, or not where it was: the user did something there. Then nothing is repaired.
    is_strange: bool,
    /// How long the repairs took so far.
    repaired: Duration,
    kind: Option<Kind>,
    lines: Vec<Line>,
    plan: Vec<Planned>,
    /// Lines that are no thing that can be drawn.
    lost: Vec<Line>,
    /// What the model was asked for, and whether something was drawn for it.
    owed: Vec<(Line, bool)>,
    /// Details that nobody would see at their size: the figure, and how many.
    skipped: Vec<(String, usize)>,
    title: Option<String>,
    /// Only wide things so far.
    background: bool,
    /// The scene has ended, or the answer that had it.
    over: bool,
    missed_in_a_row: usize,
    drawn: usize,
    /// The model was asked for what is missing. Once is all.
    asked: bool,
}

impl Cena {
    /// `None` where the hands do not know the app in front, and where something is on its board already: a scene fills all of it, and
    /// would cover that.
    pub(crate) async fn take(shared: &Arc<Mutex<SharedState>>, now: &CapturedFrame, scene: Option<Arc<Scene>>) -> Option<Self> {
        let hand = Hand::sees(shared, scene).await?;
        let area = under_the_pill(hand.area(shared).await, f64::from(now.logical_y));
        if area.w <= 0.0 || area.h <= 0.0 {
            return None;
        }
        let before = Photo::of(now.clone()).await;
        let (is_empty, welcome) = (before.as_ref().is_some_and(|before| before.is_blank(&Area { y: area.y + HELP, h: area.h - HELP, ..area })), hand.welcomes(&area));
        trace::emit("direct.board", json!({ "empty": is_empty, "welcome": welcome }));
        if !is_empty && !welcome {
            return None;
        }
        Some(Self {
            hand, area, before, now: None, is_strange: false, repaired: Duration::ZERO, kind: None, lines: Vec::new(), plan: Vec::new(), lost: Vec::new(), owed: Vec::new(), skipped: Vec::new(), title: None, background: true, over: false, missed_in_a_row: 0, drawn: 0, asked: false,
        })
    }

    pub(crate) fn height(&self) -> f64 {
        self.area.height()
    }

    /// Whether the model began to draw.
    pub(crate) fn began(&self) -> bool {
        self.kind.is_some()
    }

    /// For the question to the model.
    pub(crate) fn told(&self) -> String {
        format!("This app takes a scene. Its free area is 1000 wide and {:.0} high.\n", self.height())
    }

    /// A line of the scene that nobody can read. It stops nothing.
    pub(crate) fn unread(&mut self, said: &str) {
        self.lost.push(Line { said: said.into(), name: "uma parte que não entendi".into(), at: None });
    }

    /// The next line of the scene. It is drawn at once. `Err`: the hands do not work here.
    pub(crate) async fn part(&mut self, shared: &Arc<Mutex<SharedState>>, said: &str, part: Part) -> Result<(), String> {
        let kind = match part {
            Part::Scene(kind) => {
                if self.kind.is_none() {
                    // The model still writes meanwhile.
                    self.hand.ready(shared).await.map_err(|missed| missed.why)?;
                    self.before = self.blank(shared).await;
                    if self.before.is_none() {
                        return Err("something is on the board already, and it must stay in sight".into());
                    }
                }
                self.kind.get_or_insert(kind);
                self.over = false;
                return Ok(());
            }
            Part::End => {
                self.over = true;
                return Ok(());
            }
            _ => self.kind.unwrap_or(Kind::Illustration),
        };
        let is_wide = matches!(&part, Part::Figure { .. } | Part::Free { .. }) && width_of(&part) >= WIDE * lume_dive_lines::scene::WIDTH;
        let (name, at) = (name_of(&part), place_of(&part));
        let is_figure = matches!(part, Part::Figure { .. });
        if let Part::Title { text } = &part {
            self.title = Some(text.clone());
        }
        let shapes = self.shapes(part, kind).and_then(|shapes| self.fitting(shapes, &name, is_figure));
        let Some(shapes) = shapes else {
            self.lost.push(Line { said: said.into(), name, at });
            return Ok(());
        };
        if self.background && !is_wide {
            self.background = false;
            // What stands on the background cannot be put on it again later.
            if !self.plan.is_empty() {
                self.repairs(shared, "background").await?;
            }
        }
        if self.asked {
            // It was to write only what is missing. What it wrote again all the same is there already, and of what is there in part the
            // rest would bring the other part twice.
            let there = shapes.iter().filter(|shape| self.has(shape)).count();
            if there == shapes.len() {
                return Ok(());
            }
            if there > 0 || is_wide && self.is_on_something(&shapes) {
                self.lost.push(Line { said: said.into(), name, at });
                return Ok(());
            }
        }
        let line = self.lines.len();
        let pays = self.asked.then(|| self.owes(&name, at.as_ref())).flatten();
        self.lines.push(Line { said: said.into(), name, at });
        for shape in shapes {
            let nth = self.drawn;
            let went = self.draw(shared, &shape).await?;
            let there = on_screen(&shape, &self.area);
            self.plan.push(Planned { shape, there, line, went, nth, sight: Sight::Unknown, there_is: None });
        }
        if let Some(pays) = pays.filter(|_| self.plan.iter().any(|planned| planned.line == line && planned.went != Went::Nothing)) {
            self.owed[pays].1 = true;
        }
        Ok(())
    }

    /// What a new line of this name and at this place stands for, of what the model was asked for. One line stands for one: the user reads
    /// of the others that they are missing.
    fn owes(&self, name: &str, at: Option<&Rect>) -> Option<usize> {
        let is_at = |line: &Line| line.at.as_ref().zip(at).is_some_and(|(owed, new)| meet(owed, new, 1.0));
        let find = |fits: &dyn Fn(&Line) -> bool| self.owed.iter().position(|(line, paid)| !paid && fits(line));
        find(&|line| line.name == name && (is_at(line) || line.at.is_none())).or_else(|| find(&is_at)).or_else(|| {
            // Another piece of what was drawn already does not stand for a line that nobody could place.
            let is_a_piece = self.owed.iter().any(|(line, _)| is_at(line));
            find(&|line| line.at.is_none() && !is_a_piece)
        })
    }

    /// The board without a welcome or a line of help, for these go away with the first tool. `None`: something is on it, or nobody sees.
    async fn blank(&self, shared: &Arc<Mutex<SharedState>>) -> Option<Photo> {
        const TRIES: usize = 4;
        for nth in 0..TRIES {
            if nth > 0 {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
            if let Some(photo) = photo(shared).await.filter(|photo| photo.is_blank(&self.area)) {
                return Some(photo);
            }
        }
        None
    }

    /// One shape, and once more at once when surely nothing of it is there: it is still its turn.
    async fn draw(&mut self, shared: &Arc<Mutex<SharedState>>, shape: &Shape) -> Result<Went, String> {
        let (mut why, mut went) = (String::new(), Went::Nothing);
        for _ in 0..2 {
            match self.hand.draw(shared, shape, &self.area).await {
                Ok(()) => {
                    self.missed_in_a_row = 0;
                    self.drawn += 1;
                    return Ok(Went::Out);
                }
                Err(missed) => {
                    why = missed.why;
                    if !missed.nothing {
                        went = Went::InPart;
                        break;
                    }
                }
            }
        }
        self.missed_in_a_row += 1;
        if self.missed_in_a_row >= GIVES_UP { Err(why) } else { Ok(went) }
    }

    fn shapes(&self, part: Part, kind: Kind) -> Option<Vec<Shape>> {
        let text = |at: Point, text: String, size: Size| Shape::Text { at, text, color: INK, size };
        let shapes = match part {
            Part::Figure { name, at, color, other } => figuras::figure(&name, at, color, other)?,
            Part::Free { points, color } => vec![Shape::Polygon { points, paint: Paint::plain(color) }],
            Part::Line { points, color } => vec![Shape::Line { smooth: points.len() > 2, points, color }],
            Part::Arrow { from, to, text: said } => {
                let mut shapes = vec![Shape::Arrow { from, to, color: INK }];
                if let Some(said) = said {
                    shapes.push(text(self.beside(from, to, &said), said, Size::Name));
                }
                shapes
            }
            Part::Box { at, color, text: said } => {
                let middle = (at.x + at.w / 2.0, at.y + at.h / 2.0);
                let line = if kind == Kind::Diagram { INK } else { color };
                vec![Shape::Rectangle { at, paint: Paint { fill: color, line } }, text(middle, said, Size::Name)]
            }
            Part::Label { at, text: said } => vec![text(at, said, Size::Name)],
            Part::Title { text: said } => vec![text((lume_dive_lines::scene::WIDTH / 2.0, self.unit(self.hand.letter(Size::Title))), said, Size::Title)],
            Part::Scene(_) | Part::End => return None,
        };
        Some(shapes.into_iter().map(seen).collect())
    }

    /// Those that can be seen at their size. A figure may do without a detail, which is counted, and nothing may do without its largest
    /// shape.
    fn fitting(&mut self, shapes: Vec<Shape>, name: &str, is_figure: bool) -> Option<Vec<Shape>> {
        let size = |shape: &Shape| {
            let around = around(shape, &|_| 0.0);
            around.w.max(1.0) * around.h.max(1.0)
        };
        let main = shapes.iter().map(size).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?.0;
        let all = shapes.len();
        let fits: Vec<bool> = shapes.iter().map(|shape| Lapis::fits(shape, &self.area)).collect();
        if !fits[main] || !is_figure && fits.contains(&false) {
            return None;
        }
        let shapes: Vec<Shape> = shapes.into_iter().zip(fits).filter(|(_, fits)| *fits).map(|(shape, _)| shape).collect();
        if shapes.len() < all {
            self.skipped.push((name.into(), all - shapes.len()));
        }
        Some(shapes)
    }

    /// Points of the screen in units of the scene.
    fn unit(&self, points: f64) -> f64 {
        points * lume_dive_lines::scene::WIDTH / self.area.w
    }

    /// The place for the name of an arrow: at its middle, off its line by as much as the text takes.
    fn beside(&self, from: Point, to: Point, said: &str) -> Point {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let long = dx.hypot(dy).max(1.0);
        let (mut nx, mut ny) = (dy / long, -dx / long);
        // Above it, or to the right of one that goes straight down.
        if ny > 0.01 || ny.abs() <= 0.01 && nx < 0.0 {
            (nx, ny) = (-nx, -ny);
        }
        let letter = self.unit(self.hand.letter(Size::Name));
        let (half, high) = (said.chars().count() as f64 * letter * WIDTH_OF_LETTER / 2.0, letter * 0.7);
        let off = nx.abs() * half + ny.abs() * high + letter * 0.4;
        let at = ((from.0 + to.0) / 2.0 + nx * off, (from.1 + to.1) / 2.0 + ny * off);
        let most = lume_dive_lines::scene::WIDTH;
        (at.0.clamp(half.min(most / 2.0), most - half.min(most / 2.0)), at.1.clamp(high, self.height() - high))
    }

    /// Looks, draws again what is not there, and looks again. Where all is well this is one picture and nothing else. `when` is for the
    /// trace: at the end of the background the hands wait for it, and at the end of the drawing nothing does.
    async fn repairs(&mut self, shared: &Arc<Mutex<SharedState>>, when: &str) -> Result<(), String> {
        const TIMES: usize = 2;
        self.looks(shared, when).await;
        for _ in 0..TIMES {
            if self.is_strange {
                return Ok(());
            }
            let began = Instant::now();
            self.uncovers(shared).await;
            let drew = if self.is_strange { false } else { self.draws_again(shared).await? };
            self.repaired += began.elapsed();
            if !drew {
                return Ok(());
            }
            self.looks(shared, "repair").await;
        }
        Ok(())
    }

    /// Takes a picture and holds the plan against it.
    async fn looks(&mut self, shared: &Arc<Mutex<SharedState>>, when: &str) {
        let began = Instant::now();
        let photo = photo(shared).await;
        let shot = began.elapsed();
        self.judges(photo);
        let wrong = self.plan.iter().filter(|planned| planned.sight == Sight::Wrong).count();
        let gone = self.plan.iter().filter(|planned| planned.is_gone()).count();
        trace::emit("direct.scene.look", json!({ "when": when, "wrong": wrong, "gone": gone, "strange": self.is_strange, "shot_ms": shot.as_millis() as u64, "judge_ms": (began.elapsed() - shot).as_millis() as u64, "shapes": self.plan.len() }));
    }

    fn judges(&mut self, photo: Option<Photo>) {
        self.now = photo;
        self.is_strange = false;
        let (Some(before), Some(now)) = (&self.before, &self.now) else {
            for planned in &mut self.plan {
                (planned.sight, planned.there_is) = (Sight::Unknown, (planned.went == Went::Nothing).then_some(false));
            }
            return;
        };
        let there: Vec<_> = self.plan.iter().map(|planned| planned.there.clone()).collect();
        let letter = |size| self.hand.letter(size);
        let mut sights: Vec<_> = (0..there.len()).map(|at| sight(&there, at, before, now, &letter)).collect();
        let mut is_there: Vec<Option<bool>> = Vec::new();
        for (at, planned) in self.plan.iter().enumerate() {
            is_there.push(match sights[at] {
                Sight::Right => Some(true),
                // The hands know when nothing went out at all.
                _ if planned.went == Went::Nothing => Some(false),
                _ => came(&there, at, &sights, &is_there, before, now, &letter),
            });
            if planned.went != Went::Out && sights[at] != Sight::Right {
                sights[at] = Sight::Wrong;
            }
        }
        let odd: Vec<bool> = sights.iter().zip(&is_there).map(|(sight, there_is)| *sight == Sight::Wrong && *there_is == Some(true)).collect();
        self.is_strange = is_strange(&there, &odd, &self.area, before, now, &letter);
        for ((planned, sight), there_is) in self.plan.iter_mut().zip(sights).zip(is_there) {
            (planned.sight, planned.there_is) = (sight, there_is);
        }
    }

    /// Draws what is surely not on the board, where nothing that came after it touches it: it comes out on top of all. The last one is
    /// taken back first when something else came of it. Whether there was something to draw.
    async fn draws_again(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<bool, String> {
        let odd = self.last().filter(|at| self.plan[*at].sight == Sight::Wrong && self.plan[*at].there_is == Some(true));
        if let Some(at) = odd
            && self.hand.undo(shared).await.is_ok()
        {
            self.looks(shared, "repair").await;
            if self.is_strange || !self.plan[at].is_gone() {
                return Ok(false);
            }
        }
        let mut any = false;
        for at in 0..self.plan.len() {
            if self.plan[at].is_missing() && self.on_it(at).is_empty() {
                let shape = self.plan[at].shape.clone();
                self.plan[at].nth = self.drawn;
                self.plan[at].went = self.draw(shared, &shape).await?;
                self.plan[at].there_is = None;
                any = true;
            }
        }
        Ok(any)
    }

    /// The last shape that went to the board, as far as it is known to be there.
    fn last(&self) -> Option<usize> {
        let last = (0..self.plan.len()).filter(|at| !self.plan[*at].is_gone()).max_by_key(|at| self.plan[*at].nth)?;
        (self.plan[last].there_is == Some(true)).then_some(last)
    }

    /// Takes off what lies on a missing shape, so that all of it can be drawn in its turn. One by one, from the front: a click where a
    /// picture shows it, and a picture that tells whether that very one went. The board was empty when the drawing began, and nothing is
    /// taken off where the picture shows anything that is not of it.
    async fn uncovers(&mut self, shared: &Arc<Mutex<SharedState>>) {
        let began = Instant::now();
        let mut off = 0;
        let mut why = "";
        'all: for at in 0..self.plan.len() {
            if !self.plan[at].is_missing() || self.on_it(at).is_empty() {
                continue;
            }
            let Some(on_top) = self.lies_on(at).filter(|on_top| on_top.iter().all(|piece| self.grip(*piece).is_some())) else {
                why = "too much on it";
                continue;
            };
            for piece in on_top.into_iter().rev() {
                if self.repaired + began.elapsed() >= REPAIRS {
                    why = "time";
                    break 'all;
                }
                let Some(grip) = self.grip(piece) else {
                    why = "hidden";
                    break 'all;
                };
                // Also one that nobody can tell to be right: it is there, and must not go in silence.
                let were: Vec<usize> = (0..self.plan.len()).filter(|other| *other != piece && self.plan[*other].there_is == Some(true)).collect();
                if self.hand.removes(shared, grip).await.is_err() {
                    why = "hands";
                    break 'all;
                }
                self.looks(shared, "repair").await;
                let is_another = were.iter().any(|other| self.plan[*other].is_gone());
                if is_another {
                    let _ = self.hand.restores(shared).await;
                    self.looks(shared, "repair").await;
                }
                if is_another || self.is_strange || !self.plan[piece].is_gone() {
                    why = if is_another { "another one went" } else { "it did not go" };
                    break 'all;
                }
                off += 1;
            }
        }
        if off > 0 || !why.is_empty() {
            trace::emit("direct.scene.back", json!({ "off": off, "why": why, "ms": began.elapsed().as_millis() as u64, "repaired_ms": self.repaired.as_millis() as u64 }));
        }
    }

    /// What lies on the shape `at`, and what lies on that, in the order in which it was drawn. `None` when it is too much, or when a
    /// picture does not show that all of it is right.
    fn lies_on(&self, at: usize) -> Option<Vec<usize>> {
        let mut all = self.on_it(at);
        let mut next = 0;
        while next < all.len() {
            if all.len() > MOST_OFF || self.plan[all[next]].sight != Sight::Right {
                return None;
            }
            for later in self.on_it(all[next]) {
                if !all.contains(&later) {
                    all.push(later);
                }
            }
            next += 1;
        }
        all.sort_unstable();
        Some(all)
    }

    /// A point of the screen where the last picture shows the shape `at` in front of all others.
    fn grip(&self, at: usize) -> Option<Point> {
        const ACROSS: usize = 15;
        let (now, there) = (self.now.as_ref()?, &self.plan[at].there);
        let letter = |size| self.hand.letter(size);
        let is_free = |point: &Point| !self.plan[at + 1..].iter().any(|later| !later.is_gone() && depth(&later.there, *point, &letter) > -EDGE);
        let has = |point: &Point, color: Color| now.near(*point, color.rgb(), 1).is_some_and(|away| away <= ALIKE);
        match there {
            Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } => {
                let rect = around(there, &letter);
                let step = |i: usize, from: f64, size: f64| from + size * (i as f64 + 0.5) / ACROSS as f64;
                let all = (0..ACROSS * ACROSS).map(|i| (step(i % ACROSS, rect.x, rect.w), step(i / ACROSS, rect.y, rect.h)));
                let deep = |point: &Point| depth(there, *point, &letter);
                all.filter(|point| deep(point) > EDGE && is_free(point) && has(point, paint.fill)).max_by(|a, b| deep(a).total_cmp(&deep(b)))
            }
            Shape::Line { color, .. } | Shape::Arrow { color, .. } => {
                let all: Vec<Point> = outline(there).into_iter().filter(|point| is_free(point) && has(point, *color)).collect();
                all.get(all.len() / 2).copied()
            }
            Shape::Text { at: middle, .. } => Some(*middle).filter(is_free),
        }
    }

    /// What came after the shape `at`, may be on the board and touches it.
    fn on_it(&self, at: usize) -> Vec<usize> {
        (at + 1..self.plan.len()).filter(|later| !self.plan[*later].is_gone() && touches(&self.plan[at].there, &self.plan[*later].there, &|size| self.hand.letter(size))).collect()
    }

    /// Whether this line would cover something of the drawing if it came now, at the end of it.
    fn would_cover(&self, line: usize) -> bool {
        let of_line = |planned: &&Planned| planned.line == line && planned.covers();
        self.plan.iter().filter(of_line).any(|planned| self.plan.iter().filter(|later| later.line > line && !later.is_gone()).any(|later| self.is_over(&planned.there, &later.there)))
    }

    /// Whether `shape` lies on the line of `below`, or on the middle of a text.
    fn is_over(&self, shape: &Shape, below: &Shape) -> bool {
        let points = if let Shape::Text { at, .. } = below { vec![*at] } else { outline(below) };
        points.into_iter().any(|point| depth(shape, point, &|size| self.hand.letter(size)) > 0.0)
    }

    /// The same for shapes that are new.
    fn is_on_something(&self, shapes: &[Shape]) -> bool {
        let there = shapes.iter().map(|shape| on_screen(shape, &self.area));
        there.into_iter().any(|shape| self.plan.iter().any(|planned| !planned.is_gone() && self.is_over(&shape, &planned.there)))
    }

    /// Whether the board may have `shape` already, at about this place.
    fn has(&self, shape: &Shape) -> bool {
        let letter = |size| self.hand.letter(size);
        let new = on_screen(shape, &self.area);
        let a = around(&new, &letter);
        self.plan.iter().filter(|planned| !planned.is_gone()).any(|planned| {
            let b = around(&planned.there, &letter);
            let off = EDGE + 0.1 * a.w.max(a.h).min(b.w.max(b.h));
            let is_near = [(a.x, b.x), (a.y, b.y), (a.x + a.w, b.x + b.w), (a.y + a.h, b.y + b.h)].iter().all(|(a, b)| (a - b).abs() <= off);
            let is_same = match (&new, &planned.there) {
                (Shape::Text { text, .. }, Shape::Text { text: other, .. }) => text == other,
                (one, other) => std::mem::discriminant(one) == std::mem::discriminant(other),
            };
            is_near && is_same
        })
    }

    /// After the last line: looks, repairs what can be repaired without a model, and looks again. What is still missing goes to the
    /// model once, as the text that comes back.
    pub(crate) async fn ends(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<Option<String>, String> {
        self.repairs(shared, "end").await?;
        let count = |sight| self.plan.iter().filter(|planned| planned.sight == sight).count();
        trace::emit(
            "direct.scene",
            json!({
                "kind": format!("{:?}", self.kind), "lines": self.lines.len(), "lost": self.lost.len(), "shapes": self.plan.len(), "drawn": self.drawn,
                "right": count(Sight::Right), "wrong": count(Sight::Wrong), "unknown": count(Sight::Unknown), "asked": self.asked,
                "skipped": self.skipped,
            }),
        );
        // What is missing now and has something on it would cover that, and of what is there in part the rest would come twice. The user
        // reads that it is missing.
        let is_whole = |line: usize| self.plan.iter().filter(|planned| planned.line == line).all(Planned::is_missing);
        let gone: Vec<usize> = self.wrong_lines().into_iter().filter(|line| is_whole(*line) && !self.would_cover(*line)).collect();
        let owed: Vec<Line> = gone.iter().map(|line| &self.lines[*line]).chain(&self.lost).cloned().collect();
        let missing: Vec<&str> = owed.iter().map(|line| line.said.as_str()).collect();
        if missing.is_empty() || self.asked || !self.over {
            return Ok(None);
        }
        let told = format!(
            "These lines of your scene are not on the drawing:\n{}\nAll the others are, or cannot be repaired. Write a scene with only these again, in another way where a line could not be read or has no such figure, and end. \
             They come out on top of the rest.\n",
            missing.join("\n")
        );
        self.asked = true;
        self.owed = owed.into_iter().map(|line| (line, false)).collect();
        self.lost.clear();
        // What it writes now stands for them.
        self.plan.retain(|planned| !gone.contains(&planned.line));
        Ok(Some(told))
    }

    /// Leaves the app as it was, once nothing is drawn any more.
    pub(crate) async fn leaves(&mut self, shared: &Arc<Mutex<SharedState>>) {
        self.hand.ends(shared).await;
    }

    fn wrong_lines(&self) -> Vec<usize> {
        let mut lines: Vec<_> = self.plan.iter().filter(|planned| planned.sight == Sight::Wrong).map(|planned| planned.line).collect();
        lines.dedup();
        lines
    }

    fn missing(&self) -> impl Iterator<Item = &Line> {
        self.wrong_lines().into_iter().map(|line| &self.lines[line]).chain(&self.lost).chain(self.owed.iter().filter(|(_, paid)| !paid).map(|(line, _)| line))
    }

    /// How it ended, for the user, and whether all of it is there. `said` is what the model wrote of it.
    pub(crate) fn says(&self, said: Option<&str>) -> (bool, String) {
        if self.plan.is_empty() {
            return (false, "Não desenhei nada.".into());
        }
        if !self.over {
            return (false, "O desenho ficou pela metade: a resposta da IA acabou antes do fim dele.".into());
        }
        let said = said.map(str::trim).filter(|said| !said.is_empty());
        let done = said.map(str::to_string).unwrap_or_else(|| self.title.as_ref().map_or("Pronto, desenhei.".into(), |title| format!("Pronto, desenhei «{title}».")));
        let mut names: Vec<&str> = Vec::new();
        for line in self.missing() {
            if !names.contains(&line.name.as_str()) {
                names.push(&line.name);
            }
        }
        if !names.is_empty() {
            const TOLD: usize = 5;
            let more = if names.len() > TOLD { format!(" e mais {}", names.len() - TOLD) } else { String::new() };
            return (false, format!("Desenhei, mas não saiu tudo: faltou {}{more}.", names[..names.len().min(TOLD)].join(", ")));
        }
        let proven = self.plan.iter().filter(|planned| planned.sight == Sight::Right).count();
        if proven * 2 < self.plan.len() {
            return (true, format!("{done} Não consegui conferir tudo pela foto: olhe se está como você quer."));
        }
        (true, done)
    }
}

/// What the pill of Dive leaves of `area`, on a screen that begins at `top`. A window that fills the screen has its board under it.
fn under_the_pill(area: Area, top: f64) -> Area {
    /// Its lower edge and some room, from the top of the screen.
    const PILL: f64 = 92.0;
    let y = area.y.max(top + PILL);
    Area { y, h: area.y + area.h - y, ..area }
}

fn width_of(part: &Part) -> f64 {
    match part {
        Part::Figure { at, .. } | Part::Box { at, .. } => at.w,
        Part::Free { points, .. } => {
            let xs = || points.iter().map(|(x, _)| *x);
            xs().fold(0.0, f64::max) - xs().fold(f64::INFINITY, f64::min)
        }
        _ => 0.0,
    }
}

fn place_of(part: &Part) -> Option<Rect> {
    let around = |points: &[Point]| {
        let ends = |of: fn(&Point) -> f64| points.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), at| (low.min(at), high.max(at)));
        let ((left, right), (top, low)) = (ends(|point| point.0), ends(|point| point.1));
        Rect { x: left, y: top, w: right - left, h: low - top }
    };
    match part {
        Part::Figure { at, .. } | Part::Box { at, .. } => Some(*at),
        Part::Free { points, .. } | Part::Line { points, .. } => Some(around(points)),
        Part::Arrow { from, to, .. } => Some(around(&[*from, *to])),
        Part::Label { at, .. } => Some(around(&[*at])),
        Part::Title { .. } | Part::Scene(_) | Part::End => None,
    }
}

fn name_of(part: &Part) -> String {
    match part {
        Part::Figure { name, .. } => name.clone(),
        Part::Free { .. } => "uma figura".into(),
        Part::Line { .. } => "um traço".into(),
        Part::Arrow { text: None, .. } => "uma seta".into(),
        Part::Arrow { text: Some(text), .. } => format!("a seta «{text}»"),
        Part::Box { text, .. } => format!("a caixa «{text}»"),
        Part::Label { text, .. } => format!("o nome «{text}»"),
        Part::Title { .. } => "o título".into(),
        Part::Scene(_) | Part::End => String::new(),
    }
}

fn is_pale(color: Color) -> bool {
    far(color.rgb(), [255, 255, 255]) < ALIKE
}

/// What is almost as white as the paper gets a line around it that can be seen.
fn seen(shape: Shape) -> Shape {
    let edged = |paint: Paint| {
        let hue = if paint.fill.hue == Hue::White { Hue::Gray } else { paint.fill.hue };
        if is_pale(paint.fill) && is_pale(paint.line) { Paint { line: Color::new(hue, 4), ..paint } } else { paint }
    };
    match shape {
        Shape::Ellipse { at, paint } => Shape::Ellipse { at, paint: edged(paint) },
        Shape::Rectangle { at, paint } => Shape::Rectangle { at, paint: edged(paint) },
        Shape::Polygon { points, paint } => Shape::Polygon { points, paint: edged(paint) },
        Shape::Line { points, color, smooth } if is_pale(color) => {
            let hue = if color.hue == Hue::White { Hue::Gray } else { color.hue };
            Shape::Line { points, color: Color::new(hue, 4), smooth }
        }
        other => other,
    }
}

// ---- the plan against the picture ----

/// How wide a letter is, in parts of its height.
const WIDTH_OF_LETTER: f64 = 0.55;

/// The head of an arrow goes so far from its tip.
const HEAD: f64 = 14.0;

fn on_screen(shape: &Shape, area: &Area) -> Shape {
    let place = |at: &Rect| {
        let ((x, y), (right, low)) = (area.screen((at.x, at.y)), area.screen((at.x + at.w, at.y + at.h)));
        Rect { x, y, w: right - x, h: low - y }
    };
    let all = |points: &[Point]| points.iter().map(|point| area.screen(*point)).collect();
    match shape.clone() {
        Shape::Ellipse { at, paint } => Shape::Ellipse { at: place(&at), paint },
        Shape::Rectangle { at, paint } => Shape::Rectangle { at: place(&at), paint },
        Shape::Polygon { points, paint } => Shape::Polygon { points: all(&points), paint },
        Shape::Line { points, color, smooth } => Shape::Line { points: all(&points), color, smooth },
        Shape::Arrow { from, to, color } => Shape::Arrow { from: area.screen(from), to: area.screen(to), color },
        Shape::Text { at, text, color, size } => Shape::Text { at: area.screen(at), text, color, size },
    }
}

fn to_segment((x, y): Point, (ax, ay): Point, (bx, by): Point) -> f64 {
    let (dx, dy) = (bx - ax, by - ay);
    let along = if dx == 0.0 && dy == 0.0 { 0.0 } else { (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0) };
    (x - ax - along * dx).hypot(y - ay - along * dy)
}

/// How deep `at` is inside of `shape`, in points of the screen. Below zero it is outside, by about so much.
fn depth(shape: &Shape, at: Point, letter: &impl Fn(Size) -> f64) -> f64 {
    let in_rect = |x: f64, y: f64, w: f64, h: f64| (at.0 - x).min(x + w - at.0).min(at.1 - y).min(y + h - at.1);
    let along = |points: &[Point]| points.windows(2).map(|ends| to_segment(at, ends[0], ends[1])).fold(f64::INFINITY, f64::min);
    match shape {
        Shape::Ellipse { at: rect, .. } => {
            let (rx, ry) = (rect.w / 2.0, rect.h / 2.0);
            let away = ((at.0 - rect.x - rx) / rx).hypot((at.1 - rect.y - ry) / ry);
            (1.0 - away) * rx.min(ry)
        }
        Shape::Rectangle { at: rect, .. } => in_rect(rect.x, rect.y, rect.w, rect.h),
        Shape::Polygon { points, .. } => {
            let sides = || points.iter().zip(points.iter().cycle().skip(1));
            let is_in = sides().filter(|(a, b)| (a.1 > at.1) != (b.1 > at.1) && at.0 < (b.0 - a.0) * (at.1 - a.1) / (b.1 - a.1) + a.0).count() % 2 == 1;
            let edge = sides().map(|(a, b)| to_segment(at, *a, *b)).fold(f64::INFINITY, f64::min);
            if is_in { edge } else { -edge }
        }
        Shape::Line { points, .. } => -along(points),
        Shape::Arrow { from, to, .. } => {
            // Its head is wider than its line.
            let head = HEAD - (at.0 - to.0).hypot(at.1 - to.1);
            head.max(-along(&[*from, *to]))
        }
        Shape::Text { at: middle, text, size, .. } => {
            let (w, h) = (text.chars().count() as f64 * letter(*size) * WIDTH_OF_LETTER, letter(*size) * 1.3);
            in_rect(middle.0 - w / 2.0, middle.1 - h / 2.0, w, h)
        }
    }
}

/// Points on the line of a shape, or of a stroke, without its ends.
fn outline(shape: &Shape) -> Vec<Point> {
    const EACH: usize = 28;
    let along = |points: &[Point]| -> Vec<Point> {
        let long: f64 = points.windows(2).map(|ends| (ends[1].0 - ends[0].0).hypot(ends[1].1 - ends[0].1)).sum();
        let mut out = Vec::new();
        for i in 0..EACH {
            let mut left = long * (0.1 + 0.8 * i as f64 / (EACH - 1) as f64);
            for ends in points.windows(2) {
                let part = (ends[1].0 - ends[0].0).hypot(ends[1].1 - ends[0].1);
                if left <= part && part > 0.0 {
                    out.push((ends[0].0 + (ends[1].0 - ends[0].0) * left / part, ends[0].1 + (ends[1].1 - ends[0].1) * left / part));
                    break;
                }
                left -= part;
            }
        }
        out
    };
    match shape {
        Shape::Ellipse { at, .. } => (0..EACH)
            .map(|i| {
                let turn = i as f64 / EACH as f64 * std::f64::consts::TAU;
                (at.x + at.w / 2.0 * (1.0 + turn.cos()), at.y + at.h / 2.0 * (1.0 + turn.sin()))
            })
            .collect(),
        Shape::Rectangle { at, .. } => along(&[(at.x, at.y), (at.x + at.w, at.y), (at.x + at.w, at.y + at.h), (at.x, at.y + at.h), (at.x, at.y)]),
        Shape::Polygon { points, .. } => along(&points.iter().chain(points.first()).copied().collect::<Vec<_>>()),
        Shape::Line { points, .. } => along(points),
        Shape::Arrow { from, to, .. } => along(&[*from, *to]),
        Shape::Text { .. } => Vec::new(),
    }
}

fn around(shape: &Shape, letter: &impl Fn(Size) -> f64) -> Rect {
    let points = match shape {
        Shape::Ellipse { at, .. } | Shape::Rectangle { at, .. } => return *at,
        Shape::Polygon { points, .. } | Shape::Line { points, .. } => points.clone(),
        Shape::Arrow { from, to, .. } => vec![*from, *to],
        Shape::Text { at, text, size, .. } => {
            let (w, h) = (text.chars().count() as f64 * letter(*size) * WIDTH_OF_LETTER, letter(*size) * 1.3);
            return Rect { x: at.0 - w / 2.0, y: at.1 - h / 2.0, w, h };
        }
    };
    let ends = |of: fn(&Point) -> f64| points.iter().map(of).fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), at| (low.min(at), high.max(at)));
    let ((left, right), (top, low)) = (ends(|point| point.0), ends(|point| point.1));
    Rect { x: left, y: top, w: right - left, h: low - top }
}

/// Whether two shapes may be on each other. By their boxes, so rather once too often.
fn touches(one: &Shape, other: &Shape, letter: &impl Fn(Size) -> f64) -> bool {
    meet(&around(one, letter), &around(other, letter), EDGE)
}

/// Whether two boxes are less than `off` from each other.
fn meet(a: &Rect, b: &Rect, off: f64) -> bool {
    a.x < b.x + b.w + off && b.x < a.x + a.w + off && a.y < b.y + b.h + off && b.y < a.y + a.h + off
}

fn far(a: [u8; 3], b: [u8; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (f64::from(*a) - f64::from(b)).powi(2)).sum::<f64>().sqrt()
}

/// What the picture `now` tells of the shape `at` of the plan. `before` is from before the first of them.
fn sight(plan: &[Shape], at: usize, before: &Photo, now: &Photo, letter: &impl Fn(Size) -> f64) -> Sight {
    let shape = &plan[at];
    // On dark paper the app shows other colours than it was given.
    if !before.is_on_white(shape, letter) {
        return Sight::Unknown;
    }
    // Most shapes are far from this one, and only the others are worth to be gone along.
    let (here, boxes): (Rect, Vec<Rect>) = (around(shape, letter), plan.iter().map(|other| around(other, letter)).collect());
    let close: Vec<usize> = (0..plan.len()).filter(|i| *i != at && meet(&here, &boxes[*i], 5.0 * EDGE + HEAD)).collect();
    let covers = |i: usize, point: Point, off: f64| meet(&Rect { x: point.0, y: point.1, w: 0.0, h: 0.0 }, &boxes[i], off + HEAD) && depth(&plan[i], point, letter) > -off;
    let is_free = |point: Point, off: f64| !close.iter().any(|i| *i > at && covers(*i, point, off));
    let is_alone = |point: Point, off: f64| !close.iter().any(|i| covers(*i, point, off));
    // `None` where the colour was there already, or the picture does not reach.
    let shows = |point: Point, color: Color, near: i32| {
        let was = before.near(point, color.rgb(), near)?;
        (was > ALIKE).then(|| now.near(point, color.rgb(), near).map(|is| is <= ALIKE)).flatten()
    };
    let judged = |found: Vec<bool>, least: usize| {
        let (all, there) = (found.len(), found.iter().filter(|there| **there).count());
        match () {
            () if all < least => Sight::Unknown,
            () if there * 10 >= all * 7 => Sight::Right,
            () if there * 10 <= all * 3 => Sight::Wrong,
            () => Sight::Unknown,
        }
    };
    let on_the_line = |color: Color| judged(outline(shape).into_iter().filter(|point| is_free(*point, EDGE)).filter_map(|point| shows(point, color, 3)).collect(), 6);
    match shape {
        Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } => {
            if is_pale(paint.fill) {
                return on_the_line(paint.line);
            }
            const ACROSS: usize = 15;
            let rect = around(shape, letter);
            let grid = |out: f64| {
                let step = move |i: usize, from: f64, size: f64| from - out + (size + 2.0 * out) * (i as f64 + 0.5) / ACROSS as f64;
                (0..ACROSS * ACROSS).map(move |i| (step(i % ACROSS, rect.x, rect.w), step(i / ACROSS, rect.y, rect.h)))
            };
            let inside = judged(grid(0.0).filter(|point| depth(shape, *point, letter) > EDGE && is_free(*point, EDGE)).filter_map(|point| shows(point, paint.fill, 1)).collect(), 3);
            if inside == Sight::Unknown {
                return if paint.line == paint.fill { Sight::Unknown } else { on_the_line(paint.line) };
            }
            // The same colour right outside, where nothing else is: it is not the shape that was to be there.
            let beside: Vec<bool> = grid(4.0 * EDGE)
                .filter(|point| (-3.5 * EDGE..-1.5 * EDGE).contains(&depth(shape, *point, letter)) && is_alone(*point, EDGE))
                .filter_map(|point| shows(point, paint.fill, 1))
                .collect();
            if inside == Sight::Right && judged(beside, 4) == Sight::Right { Sight::Wrong } else { inside }
        }
        Shape::Line { color, .. } | Shape::Arrow { color, .. } => on_the_line(*color),
        Shape::Text { text, color, .. } => {
            let rect = around(shape, letter);
            let crosses = |other: &Shape| {
                let (Shape::Line { color: its, .. } | Shape::Arrow { color: its, .. }) = other else { return false };
                far(its.rgb(), color.rgb()) < 2.0 * ALIKE && outline(other).iter().any(|point| depth(shape, *point, letter) > -EDGE)
            };
            if plan.iter().enumerate().any(|(i, other)| i != at && crosses(other)) || before.inked(rect, color.rgb()).is_none_or(|was| was > 0) {
                return Sight::Unknown;
            }
            let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
            match now.inked(rect, color.rgb()) {
                Some(ink) if ink >= letters * 4 => Sight::Right,
                Some(ink) if ink <= letters => Sight::Wrong,
                _ => Sight::Unknown,
            }
        }
    }
}

/// Whether `area` shows a colour that neither the plan nor the paper has there: the user drew something, or moved what is there. `odd` are
/// the shapes that are known to have come out otherwise. Near the edge of a shape and among letters nobody can tell.
fn is_strange(plan: &[Shape], odd: &[bool], area: &Area, before: &Photo, now: &Photo, letter: &impl Fn(Size) -> f64) -> bool {
    /// In points of the screen.
    const EACH: f64 = 3.0;
    /// So many of them are no accident.
    const MOST: usize = 12;
    let boxes: Vec<Rect> = plan.iter().map(|shape| around(shape, letter)).collect();
    let is_known = |point: Point, is: [u8; 3]| {
        let here = Rect { x: point.0, y: point.1, w: 0.0, h: 0.0 };
        plan.iter().enumerate().filter(|(i, _)| meet(&here, &boxes[*i], 2.0 * EDGE + HEAD)).any(|(i, shape)| match shape {
            Shape::Text { .. } => meet(&here, &boxes[i], boxes[i].h + 0.2 * boxes[i].w),
            Shape::Line { .. } | Shape::Arrow { .. } => depth(shape, point, letter) > -2.0 * EDGE,
            Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } => {
                let deep = depth(shape, point, letter);
                deep.abs() <= EDGE || deep > 0.0 && (odd[i] || far(paint.fill.rgb(), is) <= ALIKE)
            }
        })
    };
    let (across, down) = ((area.w / EACH) as usize, (area.h / EACH) as usize);
    let points = (0..across * down).map(|i| (area.x + EACH * (i % across) as f64, area.y + EACH * (i / across) as f64));
    let new = points.filter(|point| {
        let at = |photo: &Photo| photo.pixel(*point).and_then(|(x, y)| photo.get(x, y));
        at(before).zip(at(now)).is_some_and(|(was, is)| far(was, is) > ALIKE && !is_known(*point, is))
    });
    new.take(MOST).count() == MOST
}

/// Whether something of the shape `at` came to its place, as it should be or not. Only what is sure counts: points that nothing later
/// covers, where the one below is right or where none is, and where the shape has another colour than that. `sights` and `is_there` are of
/// those before it. `None`: nobody can tell.
fn came(plan: &[Shape], at: usize, sights: &[Sight], is_there: &[Option<bool>], before: &Photo, now: &Photo, letter: &impl Fn(Size) -> f64) -> Option<bool> {
    const ACROSS: usize = 15;
    let shape = &plan[at];
    let (points, color, off): (Vec<Point>, Color, i32) = match shape {
        Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } if is_pale(paint.fill) => (outline(shape), paint.line, 3),
        Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } => {
            let rect = around(shape, letter);
            let step = |i: usize, from: f64, size: f64| from + size * (i as f64 + 0.5) / ACROSS as f64;
            let all = (0..ACROSS * ACROSS).map(|i| (step(i % ACROSS, rect.x, rect.w), step(i / ACROSS, rect.y, rect.h)));
            (all.filter(|point| depth(shape, *point, letter) > EDGE).collect(), paint.fill, 0)
        }
        Shape::Line { color, .. } | Shape::Arrow { color, .. } => (outline(shape), *color, 3),
        // Hardly any ink is where its letters should be.
        Shape::Text { .. } => return (sights[at] == Sight::Wrong).then_some(false),
    };
    let was = |point: Point| {
        for i in (0..at).rev().filter(|i| is_there[*i] != Some(false)) {
            let deep = depth(&plan[i], point, letter);
            if deep > EDGE && sights[i] == Sight::Right {
                return match &plan[i] {
                    Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } => Some(paint.fill.rgb()),
                    _ => None,
                };
            } else if deep > -EDGE {
                return None;
            }
        }
        before.pixel(point).and_then(|(x, y)| before.get(x, y))
    };
    let is_free = |point: &Point| !plan[at + 1..].iter().any(|later| depth(later, *point, letter) > -EDGE);
    let new: Vec<bool> = points
        .into_iter()
        .filter(is_free)
        .filter_map(|point| was(point).filter(|was| far(*was, color.rgb()) > ALIKE).and_then(|was| now.farthest(point, was, off)))
        .map(|away| away > ALIKE)
        .collect();
    let there = new.iter().filter(|new| **new).count();
    match new.len() {
        0..3 => None,
        all if there * 2 >= all => Some(true),
        all if there * 10 <= all => Some(false),
        _ => None,
    }
}

/// A picture of the screen, by the logical points of it.
struct Photo {
    pixels: RgbImage,
    x: f64,
    y: f64,
    /// Pixels in a point.
    scale: f64,
}

impl Photo {
    async fn of(frame: CapturedFrame) -> Option<Self> {
        use base64::Engine;
        let (x, y, wide) = (f64::from(frame.logical_x), f64::from(frame.logical_y), f64::from(frame.logical_width));
        let read = move || {
            let bytes = base64::engine::general_purpose::STANDARD.decode(frame.base64.as_bytes()).ok()?;
            image::load_from_memory(&bytes).ok().map(|image| image.to_rgb8())
        };
        let pixels = tokio::task::spawn_blocking(read).await.ok().flatten()?;
        let scale = f64::from(pixels.width()) / wide;
        (scale.is_finite() && scale > 0.0).then_some(Self { pixels, x, y, scale })
    }

    fn pixel(&self, (x, y): Point) -> Option<(i32, i32)> {
        let at = (((x - self.x) * self.scale).round(), ((y - self.y) * self.scale).round());
        let inside = at.0 >= 0.0 && at.1 >= 0.0 && at.0 < f64::from(self.pixels.width()) && at.1 < f64::from(self.pixels.height());
        inside.then_some((at.0 as i32, at.1 as i32))
    }

    fn get(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
        (x < self.pixels.width() && y < self.pixels.height()).then(|| self.pixels.get_pixel(x, y).0)
    }

    /// How far the nearest colour at `at`, or up to `off` pixels from it, is from `color`.
    fn near(&self, at: Point, color: [u8; 3], off: i32) -> Option<f64> {
        let (x, y) = self.pixel(at)?;
        let there = (-off..=off).flat_map(|dy| (-off..=off).map(move |dx| (x + dx, y + dy)));
        there.filter_map(|(x, y)| self.get(x, y)).map(|is| far(is, color)).reduce(f64::min)
    }

    /// The same for the colour that is farthest from it.
    fn farthest(&self, at: Point, color: [u8; 3], off: i32) -> Option<f64> {
        let (x, y) = self.pixel(at)?;
        let there = (-off..=off).flat_map(|dy| (-off..=off).map(move |dx| (x + dx, y + dy)));
        there.filter_map(|(x, y)| self.get(x, y)).map(|is| far(is, color)).reduce(f64::max)
    }

    /// How many pixels of `rect` have about this colour.
    fn inked(&self, rect: Rect, color: [u8; 3]) -> Option<usize> {
        let ((left, top), (right, low)) = (self.pixel((rect.x, rect.y))?, self.pixel((rect.x + rect.w, rect.y + rect.h))?);
        // The edge of a letter is half of the paper.
        Some((top..=low).flat_map(|y| (left..=right).map(move |x| (x, y))).filter_map(|(x, y)| self.get(x, y)).filter(|is| far(*is, color) < 2.5 * ALIKE).count())
    }

    /// Whether all of `area` has one colour. A grid, a paper with a pattern or one small stroke is not that.
    fn is_blank(&self, area: &Area) -> bool {
        /// The noise of a JPEG on a plain colour is far below this, and a pale grid is not.
        const OTHER: f64 = 14.0;
        let (Some((left, top)), Some((right, low))) = (self.pixel((area.x, area.y)), self.pixel((area.x + area.w - 1.0, area.y + area.h - 1.0))) else { return false };
        let all = || (top..=low).flat_map(|y| (left..=right).map(move |x| (x, y))).filter_map(|(x, y)| self.get(x, y));
        let mut each = std::collections::HashMap::new();
        all().for_each(|pixel| *each.entry(pixel).or_insert(0_usize) += 1);
        let Some((paper, _)) = each.into_iter().max_by_key(|(_, count)| *count) else { return false };
        all().filter(|pixel| far(*pixel, paper) > OTHER).take(3).count() < 3
    }

    /// Whether the paper around `shape` is white.
    fn is_on_white(&self, shape: &Shape, letter: &impl Fn(Size) -> f64) -> bool {
        let rect = around(shape, letter);
        let points = (0..25).map(|i| (rect.x + rect.w * (f64::from(i % 5) + 0.5) / 5.0, rect.y + rect.h * (f64::from(i / 5) + 0.5) / 5.0));
        let found: Vec<bool> = points.filter_map(|point| self.near(point, [255, 255, 255], 0)).map(|away| away < ALIKE).collect();
        !found.is_empty() && found.iter().filter(|white| **white).count() * 2 >= found.len()
    }
}

async fn photo(shared: &Arc<Mutex<SharedState>>) -> Option<Photo> {
    refresh_windows(shared).await;
    let (wm, config) = {
        let st = shared.lock().await;
        (st.wm_state.clone(), open_eyed(&st.config))
    };
    let edge = wm.focused_output_ref().map_or(1568, |output| {
        let (width, height) = output.logical_size();
        crate::direto::longest_edge(width, height)
    });
    Photo::of(capture_screen(&wm, &config, None, Some(edge)).await.ok()?).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// The hands that the next request finds.
        pub(crate) static FAKE: std::cell::RefCell<Option<Fake>> = const { std::cell::RefCell::new(None) };
        /// What went over the paper, in order: a word for each shape, and `undo`.
        /// The shapes that are on the paper, whatever one sees of them.
        static THERE: std::cell::RefCell<Vec<Shape>> = const { std::cell::RefCell::new(Vec::new()) };
        pub(crate) static DREW: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    const AREA: Area = Area { x: 100.0, y: 100.0, w: 600.0, h: 450.0 };

    /// Hands with a paper of their own, which is what a picture of the screen shows.
    pub(crate) struct Fake {
        paper: RgbImage,
        /// The paper without any shape.
        blank: RgbImage,
        /// What is on it, as it is on the screen.
        on: Vec<Shape>,
        /// What was on it before each thing that was done.
        undos: Vec<(Vec<Shape>, Vec<Shape>)>,
        /// What the next click takes off instead of what it should.
        slip: Option<Slip>,
        /// The user draws this once so many shapes are on the paper.
        user: Option<(usize, Shape)>,
        /// The app says that its board is empty. What it shows for that goes away when the app gets ready.
        pub(super) welcome: bool,
        /// What becomes of each shape that is drawn, from the first on. After these all is well.
        fate: std::collections::VecDeque<Fate>,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Slip {
        Nothing,
        /// This one, counted from the first shape on the paper.
        Another(usize),
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) enum Fate {
        Fine,
        /// It says so, and it is there in another colour.
        Odd,
        /// It says so, and so much of it is there that a picture cannot tell whether it is right: only that something came.
        Part,
        /// It says so, and nothing is there.
        Lost,
        /// It says that nothing went out.
        Refused,
        /// The app does not even get ready.
        Unready,
    }

    impl Fake {
        pub(crate) fn new(fate: &[Fate]) -> Self {
            let blank = RgbImage::from_pixel(800, 600, image::Rgb([255; 3]));
            let fake = Self { paper: blank.clone(), blank, on: Vec::new(), undos: Vec::new(), slip: None, user: None, welcome: false, fate: fate.iter().copied().collect() };
            fake.shows();
            fake
        }

        fn shows(&self) {
            use base64::Engine;
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90).encode_image(&self.paper).unwrap();
            let base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            crate::capture::PICTURE.set(Some(CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, base64, ..CapturedFrame::default() }));
        }

        /// With this on the paper, as a picture before the request shows it.
        fn with(mut self, shapes: &[Shape]) -> Self {
            shapes.iter().for_each(|shape| paint(&mut self.paper, &on_screen(shape, &AREA)));
            self.shows();
            self
        }

        fn with_welcome(self) -> Self {
            let text = Shape::Text { at: (500.0, 300.0), text: "Tudo fica salvo no navegador".into(), color: Color::new(Hue::Gray, 4), size: Size::Title };
            Self { welcome: true, ..self.with(&[text]) }
        }

        pub(super) fn ready(&mut self) -> Result<(), Missed> {
            if std::mem::take(&mut self.welcome) {
                self.paper = RgbImage::from_pixel(800, 600, image::Rgb([255; 3]));
                self.shows();
            }
            if self.fate.front() == Some(&Fate::Unready) { Err(Missed { nothing: true, why: "the tools do not stay".into() }) } else { Ok(()) }
        }

        pub(super) fn area(&self) -> Area {
            AREA
        }

        pub(super) fn draw(&mut self, shape: &Shape, area: &Area) -> Result<(), Missed> {
            let fate = self.fate.pop_front().unwrap_or(Fate::Fine);
            let word = format!("{shape:?}").split(' ').next().unwrap().to_lowercase();
            if fate == Fate::Refused {
                DREW.with_borrow_mut(|drew| drew.push(format!("no {word}")));
                return Err(Missed { nothing: true, why: "a cor não apareceu".into() });
            }
            DREW.with_borrow_mut(|drew| drew.push(word));
            if fate != Fate::Lost {
                self.keeps();
                THERE.with_borrow_mut(|there| there.push(shape.clone()));
                let mut shape = on_screen(shape, area);
                if let (Fate::Odd, Shape::Polygon { paint, .. }) = (fate, &mut shape) {
                    *paint = Paint::plain(Color::new(Hue::Purple, 5));
                }
                if let (Fate::Part, Shape::Polygon { points, .. }) = (fate, &mut shape) {
                    let left = points.iter().map(|point| point.0).fold(f64::INFINITY, f64::min);
                    points.iter_mut().for_each(|point| point.0 = left + 0.6 * (point.0 - left));
                }
                paint(&mut self.paper, &shape);
                self.on.push(shape);
            }
            if let Some((_, theirs)) = self.user.take_if(|(when, _)| *when <= self.on.len()) {
                let theirs = on_screen(&theirs, area);
                paint(&mut self.paper, &theirs);
                paint(&mut self.blank, &theirs);
            }
            self.shows();
            Ok(())
        }

        fn keeps(&mut self) {
            self.undos.push((self.on.clone(), THERE.with_borrow(Clone::clone)));
        }

        fn paints(&mut self) {
            self.paper = self.blank.clone();
            self.on.iter().for_each(|shape| paint(&mut self.paper, shape));
            self.shows();
        }

        pub(super) fn removes(&mut self, at: Point) -> Result<(), Missed> {
            DREW.with_borrow_mut(|drew| drew.push("remove".into()));
            let hit = self.on.iter().rposition(|shape| depth(shape, at, &letter) > if matches!(shape, Shape::Line { .. } | Shape::Arrow { .. }) { -4.0 } else { 0.0 });
            let hit = match self.slip.take() {
                Some(Slip::Nothing) => None,
                Some(Slip::Another(which)) => Some(which),
                None => hit,
            };
            if let Some(hit) = hit {
                self.keeps();
                self.on.remove(hit);
                THERE.with_borrow_mut(|there| there.remove(hit));
                self.paints();
            }
            Ok(())
        }

        pub(super) fn restores(&mut self) -> Result<(), Missed> {
            DREW.with_borrow_mut(|drew| drew.push("restore".into()));
            self.goes_back();
            Ok(())
        }

        fn goes_back(&mut self) {
            let (on, there) = self.undos.pop().expect("an undo of what was there before this drawing");
            self.on = on;
            THERE.set(there);
            self.paints();
        }

        pub(super) fn undo(&mut self) -> Result<(), Missed> {
            DREW.with_borrow_mut(|drew| drew.push("undo".into()));
            self.goes_back();
            Ok(())
        }
    }

    pub(crate) fn letter(size: Size) -> f64 {
        if size == Size::Title { 28.0 } else { 20.0 }
    }

    /// `shape` as an app would show it.
    pub(crate) fn paint(paper: &mut RgbImage, shape: &Shape) {
        let near = around(shape, &letter);
        for (x, y, pixel) in paper.enumerate_pixels_mut() {
            if !meet(&Rect { x: f64::from(x), y: f64::from(y), w: 0.0, h: 0.0 }, &near, HEAD + 2.0) {
                continue;
            }
            let depth = depth(shape, (f64::from(x), f64::from(y)), &letter);
            let color = match shape {
                Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } if depth > -1.0 => if depth < 1.0 { paint.line } else { paint.fill },
                Shape::Line { color, .. } | Shape::Arrow { color, .. } if depth > -1.5 => *color,
                // strokes of letters
                Shape::Text { color, .. } if depth > 3.0 && x % 5 < 2 => *color,
                _ => continue,
            };
            pixel.0 = color.rgb();
        }
    }

    fn photo_of(shapes: &[Shape]) -> Photo {
        let mut paper = RgbImage::from_pixel(800, 600, image::Rgb([255; 3]));
        shapes.iter().for_each(|shape| paint(&mut paper, shape));
        Photo { pixels: paper, x: 0.0, y: 0.0, scale: 1.0 }
    }

    fn ball(x: f64, y: f64, size: f64, color: Color) -> Shape {
        Shape::Ellipse { at: Rect { x, y, w: size, h: size }, paint: Paint::plain(color) }
    }

    #[test]
    fn a_picture_tells_what_is_there_what_is_not_and_what_it_cannot_tell() {
        let (red, green, white) = (Color::new(Hue::Red, 4), Color::new(Hue::Green, 3), Color::new(Hue::White, 3));
        let text = Shape::Text { at: (400.0, 500.0), text: "Vento".into(), color: INK, size: Size::Name };
        let arrow = Shape::Arrow { from: (500.0, 100.0), to: (700.0, 300.0), color: INK };
        let snow = seen(ball(50.0, 300.0, 100.0, white));
        let hill = Shape::Polygon { points: vec![(200.0, 550.0), (350.0, 350.0), (500.0, 550.0)], paint: Paint::plain(green) };
        let plan = vec![ball(100.0, 100.0, 120.0, red), hill.clone(), text.clone(), arrow.clone(), snow.clone()];
        let clean = photo_of(&[]);
        let of = |plan: &[Shape], before: &Photo, now: &Photo| (0..plan.len()).map(|at| sight(plan, at, before, now, &letter)).collect::<Vec<_>>();
        // The text is in front of the hill, and both are told.
        assert_eq!(of(&plan, &clean, &photo_of(&plan)), [Sight::Right; 5]);
        assert_eq!(of(&plan, &clean, &clean), [Sight::Wrong; 5]);
        for missing in 0..plan.len() {
            let there: Vec<_> = plan.iter().enumerate().filter(|(i, _)| *i != missing).map(|(_, shape)| shape.clone()).collect();
            let sights = of(&plan, &clean, &photo_of(&there));
            assert!(sights[missing] == Sight::Wrong && sights.iter().filter(|sight| **sight == Sight::Right).count() == 4, "{missing}: {sights:?}");
        }
        // in another colour, at another place, or all over
        let one = &plan[..1];
        assert_eq!(of(one, &clean, &photo_of(&[ball(100.0, 100.0, 120.0, green)])), [Sight::Wrong]);
        assert_eq!(of(one, &clean, &photo_of(&[ball(300.0, 300.0, 120.0, red)])), [Sight::Wrong]);
        assert_eq!(of(one, &clean, &photo_of(&[ball(0.0, 0.0, 500.0, red)])), [Sight::Wrong]);
        // it was as red before
        let was = photo_of(&[ball(60.0, 60.0, 200.0, red)]);
        assert_eq!(of(one, &was, &was), [Sight::Unknown]);
        // white on white without its line, all of it behind something else, or on dark paper
        assert_eq!(of(&[ball(50.0, 300.0, 100.0, white)], &clean, &clean), [Sight::Unknown]);
        let hidden = vec![ball(150.0, 150.0, 40.0, red), ball(100.0, 100.0, 200.0, green)];
        assert_eq!(of(&hidden, &clean, &photo_of(&hidden)), [Sight::Unknown, Sight::Right]);
        let dark = Photo { pixels: RgbImage::from_pixel(800, 600, image::Rgb([18; 3])), x: 0.0, y: 0.0, scale: 1.0 };
        assert_eq!(of(one, &dark, &dark), [Sight::Unknown]);
    }

    #[test]
    fn the_board_begins_under_the_pill() {
        let of = |y, top| under_the_pill(Area { y, h: 900.0, ..AREA }, top);
        assert_eq!((of(76.0, 0.0).y, of(76.0, 0.0).h), (92.0, 884.0), "all of the screen");
        assert_eq!((of(160.0, 0.0).y, of(160.0, 0.0).h), (160.0, 900.0), "a window with a bar of its own");
        assert_eq!(of(1156.0, 1080.0).y, 1172.0, "a screen under another");
    }

    #[test]
    fn the_name_of_an_arrow_is_beside_its_middle() {
        let cena = Cena {
            hand: Hand::Fake(Fake::new(&[])), area: AREA, before: None, now: None, is_strange: false, repaired: Duration::ZERO, kind: None, lines: Vec::new(), plan: Vec::new(), lost: Vec::new(), owed: Vec::new(), skipped: Vec::new(), title: None, background: true, over: false, missed_in_a_row: 0, drawn: 0, asked: false,
        };
        for (from, to) in [((200.0, 300.0), (600.0, 300.0)), ((600.0, 300.0), (200.0, 300.0)), ((400.0, 100.0), (400.0, 600.0)), ((400.0, 600.0), (400.0, 100.0)), ((200.0, 200.0), (600.0, 500.0)), ((200.0, 500.0), (600.0, 200.0))] {
            let shapes = cena.shapes(Part::Arrow { from, to, text: Some("sobe devagar".into()) }, Kind::Illustration).unwrap();
            let [arrow, name] = [0, 1].map(|at| on_screen(&shapes[at], &AREA));
            assert!(outline(&arrow).iter().all(|point| depth(&name, *point, &letter) < 0.0), "{from:?} {to:?}: {name:?}");
            let Shape::Text { at, .. } = &shapes[1] else { panic!("{name:?}") };
            let off = (at.0 - (from.0 + to.0) / 2.0).hypot(at.1 - (from.1 + to.1) / 2.0);
            assert!(off < 200.0, "{off}");
        }
    }

    /// What the user reads at the end of a drawing by a model that writes `replies`, with hands of this `fate`, and what it was asked.
    async fn drawn(name: &str, replies: &[&[&str]], fate: &[Fate]) -> (bool, String, Vec<String>, Vec<String>) {
        drawn_by(name, replies, Fake::new(fate)).await
    }

    async fn drawn_by(name: &str, replies: &[&[&str]], fake: Fake) -> (bool, String, Vec<String>, Vec<String>) {
        let (cli, mind) = crate::direct::tests::writes(name, replies, false);
        let (shared, seen, task) = crate::direct::tests::turn_of(name, "desenha", mind).await;
        DREW.take();
        // The task has not begun yet, and this is the screen that it finds.
        fake.shows();
        FAKE.set(Some(fake));
        THERE.take();
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        let there = THERE.with_borrow(Clone::clone);
        for (at, shape) in there.iter().enumerate() {
            assert!(!there[..at].contains(shape), "{name}: twice on the board: {shape:?}");
        }
        assert_eq!(crate::daemon::tests::inputs(&seen), 0, "{name}: only the hands draw");
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        (ok, summary, DREW.take(), asked.lines().map(str::to_string).collect())
    }

    const PLACE: &str = "say \"Vou desenhar.\"\nscene ilustracao\nfree blue2 0 0 1000 0 1000 500 0 500\nfree green3 0 500 1000 500 1000 750 0 750\n";
    const THINGS: &str = "free red4 100 200 200 200 200 300 100 300\nline brown5 500 550 700 600\narrow 300 450 600 450 \"vai\"\ntitle \"Um lugar\"\n";
    const END: &str = "end\ndone \"Desenhei o lugar.\"\n";

    #[tokio::test]
    async fn a_scene_is_drawn_and_looked_at_in_one_answer() {
        // in pieces, as it comes
        let (ok, says, drew, asked) = drawn("scene-whole", &[&[PLACE, &THINGS[..30], &THINGS[30..], END]], &[]).await;
        assert_eq!((ok, says.as_str()), (true, "Desenhei o lugar."), "{drew:?}");
        assert_eq!(drew, ["polygon", "polygon", "polygon", "line", "arrow", "text", "text", "left"], "in the order of the lines, each once");
        assert!(asked.len() == 1 && asked[0].contains("This app takes a scene. Its free area is 1000 wide and 750 high."), "{asked:?}");
    }

    #[tokio::test]
    async fn every_figure_of_the_catalogue_comes_out_of_a_scene() {
        for (nth, names) in figuras::names().chunks(12).enumerate() {
            let lines: String = names.iter().enumerate().map(|(i, name)| format!("fig {name} {} {} 200 180 red4\n", 20 + i % 4 * 250, 20 + i / 4 * 240)).collect();
            let (ok, says, _, asked) = drawn(&format!("scene-figures-{nth}"), &[&["scene ilustracao\n", &lines, END]], &[]).await;
            assert!(ok && asked.len() == 1, "{names:?}: {says}");
        }
    }

    #[tokio::test]
    async fn what_is_not_there_is_drawn_again_without_a_model() {
        use Fate::{Fine, Lost, Odd, Refused};
        let paper = || crate::capture::PICTURE.with_borrow(|shows| shows.as_ref().unwrap().base64.clone());
        drawn("scene-clean", &[&[PLACE, THINGS, END]], &[]).await;
        let (clean, shapes) = (paper(), THERE.with_borrow(Vec::len));
        for (name, fate, begins) in [
            // The ground, before anything stands on it. An undo would take the sky, for that is the last one there.
            ("ground", &[Fine, Lost][..], &["polygon", "polygon", "polygon", "polygon", "line"][..]),
            // It came, but not as it should be.
            ("ground-odd", &[Fine, Odd], &["polygon", "polygon", "undo", "polygon", "polygon", "line"]),
            // The sky. The ground that touches it is taken off for it, and not drawn over itself.
            ("sky", &[Lost], &["polygon", "polygon", "remove", "polygon", "polygon", "polygon", "line"]),
            ("both", &[Lost, Lost], &["polygon", "polygon", "polygon", "polygon", "polygon", "line"]),
            // One of the things, which nothing else touches: no other is taken back for it.
            ("thing", &[Fine, Fine, Lost], &["polygon", "polygon", "polygon", "line", "arrow", "text", "text", "polygon", "left"]),
            // One that did not go out is tried again in its turn.
            ("refused", &[Fine, Fine, Refused], &["polygon", "polygon", "no polygon", "polygon", "line"]),
        ] {
            let (ok, says, drew, asked) = drawn(&format!("scene-{name}"), &[&[PLACE, THINGS, END]], fate).await;
            assert!(ok && asked.len() == 1, "{name}: {says}");
            assert_eq!(drew[..begins.len()], *begins, "{name}: {drew:?}");
            assert_eq!(THERE.with_borrow(Vec::len), shapes, "{name}");
            assert!(paper() == clean, "{name}: all of it is there, and nothing else");
        }
    }

    #[tokio::test]
    async fn a_background_that_is_missing_at_the_end_is_told_and_covers_nothing() {
        use Fate::{Fine, Lost};
        let (ok, says, drew, asked) = drawn("scene-no-sky", &[&[PLACE, THINGS, "label 800 100 \"a\"\nlabel 800 200 \"b\"\n", END]], &[Lost, Fine, Lost, Fine, Lost, Fine]).await;
        assert!(!ok && says.contains("faltou uma figura") && asked.len() == 1, "{says}");
        assert_eq!(drew[8..], ["polygon", "line", "arrow", "text", "text", "text", "text", "left"], "{drew:?}");
    }

    fn shown() -> RgbImage {
        use base64::Engine;
        let base64 = crate::capture::PICTURE.with_borrow(|shows| shows.as_ref().unwrap().base64.clone());
        image::load_from_memory(&base64::engine::general_purpose::STANDARD.decode(base64).unwrap()).unwrap().to_rgb8()
    }

    /// How many pixels are not the same in both.
    fn differ(one: &RgbImage, other: &RgbImage) -> usize {
        one.pixels().zip(other.pixels()).filter(|(a, b)| far(a.0, b.0) > ALIKE).count()
    }

    fn of_figure(name: &str) -> String {
        format!("scene ilustracao\nfree blue2 0 0 1000 0 1000 500 0 500\nfree green3 0 500 1000 500 1000 750 0 750\nfig {name} 300 150 400 450 red4 brown4\nend\ndone \"Pronto.\"\n")
    }

    /// Whichever shape is lost or comes out odd, and also when the model writes all of the scene again instead of what is missing.
    #[tokio::test]
    async fn no_shape_is_on_the_board_twice_and_a_lost_one_comes_under_what_lies_on_it() {
        let (mut all, mut whole) = (0, 0);
        for figure in ["casa", "montanha", "sol", "arvore"] {
            let scene = of_figure(figure);
            let (ok, says, clean, _) = drawn(&format!("twice-{figure}"), &[&[&scene]], &[]).await;
            assert!(ok, "{figure}: {says}");
            let (shapes, clean) = (clean.len() - 1, shown());
            for lost in 0..shapes {
                for bad in [Fate::Lost, Fate::Odd] {
                    let mut fate = vec![Fate::Fine; lost];
                    fate.push(bad);
                    // `drawn` looks for shapes that are there twice.
                    let (ok, says, drew, asked) = drawn(&format!("twice-{figure}-{lost}-{bad:?}"), &[&[&scene], &[&scene]], &fate).await;
                    let there = THERE.with_borrow(Vec::len);
                    assert!(there <= shapes, "{figure} {lost} {bad:?}: {there} of {shapes}");
                    if bad == Fate::Lost {
                        (all, whole) = (all + 1, whole + usize::from(ok && there == shapes));
                        // What nobody told is a small thing, and what was repaired is as it would have been.
                        assert!(!ok || differ(&shown(), &clean) < 900, "{figure} {lost}: {} pixels, {there} of {shapes}: {drew:?}, asked {}: {says}", differ(&shown(), &clean), asked.len());
                    }
                }
            }
        }
        assert!(whole * 5 >= all * 4, "{whole} of {all} came out whole");
    }

    #[tokio::test]
    async fn when_another_one_goes_it_comes_back_and_nothing_more_is_taken_off() {
        let scene = of_figure("casa");
        // The first shape of the house, with the others on it.
        let fate = [Fate::Fine, Fate::Fine, Fate::Lost];
        for (slip, then) in [(Slip::Nothing, "left"), (Slip::Another(0), "restore")] {
            let (ok, says, drew, asked) = drawn_by(&format!("slip-{slip:?}"), &[&[&scene]], Fake { slip: Some(slip), ..Fake::new(&fate) }).await;
            assert!(!ok && says.contains("faltou casa") && asked.len() == 1, "{slip:?}: {says}");
            let at = drew.iter().position(|what| what == "remove").expect("it tried");
            assert_eq!(drew[at + 1], then, "{slip:?}: {drew:?}");
            assert!(drew.iter().filter(|what| *what == "remove").count() == 1 && drew.last().unwrap() == "left", "{slip:?}: {drew:?}");
            assert_eq!(THERE.with_borrow(Vec::len), drew.iter().filter(|what| !["remove", "restore", "left"].contains(&what.as_str())).count() - 1, "all but the one that was lost");
        }
    }

    /// A picture shows that it is there, and not whether it is right.
    #[tokio::test]
    async fn one_that_nobody_can_tell_to_be_right_comes_back_too_when_it_goes() {
        let scene = of_figure("casa").replace("fig ", "free red4 40 40 240 40 240 140 40 140\nfig ");
        let fate = [Fate::Fine, Fate::Fine, Fate::Part, Fate::Lost];
        let (ok, says, drew, _) = drawn_by("slip-part", &[&[&scene]], Fake { slip: Some(Slip::Another(2)), ..Fake::new(&fate) }).await;
        assert!(!ok && says.contains("faltou casa"), "{says}");
        let at = drew.iter().position(|what| what == "remove").expect("it tried");
        assert_eq!(drew[at..], ["remove", "restore", "left"], "{drew:?}");
        // The third to come was that one, and the one after it was lost.
        assert_eq!(THERE.with_borrow(Vec::len), at - 1, "all but the one that was lost");
        assert!(THERE.with_borrow(|there| matches!(&there[2], Shape::Polygon { points, .. } if points.len() == 4)), "and it is in its place");
    }

    #[tokio::test]
    async fn what_the_user_did_meanwhile_is_left_alone() {
        let scene = of_figure("casa");
        let theirs = Shape::Line { points: vec![(60.0, 60.0), (260.0, 200.0)], color: INK, smooth: false };
        let fake = Fake { user: Some((3, theirs)), ..Fake::new(&[Fate::Fine, Fate::Fine, Fate::Lost]) };
        let (ok, says, drew, _) = drawn_by("user-draws", &[&[&scene]], fake).await;
        assert!(!ok && says.contains("faltou casa"), "{says}");
        assert!(!drew.iter().any(|what| ["remove", "undo", "restore"].contains(&what.as_str())), "{drew:?}");
        assert_eq!(drew.iter().filter(|what| *what != "left").count(), THERE.with_borrow(Vec::len) + 1, "and nothing is drawn again over it: {drew:?}");
    }

    #[tokio::test]
    async fn what_the_hands_cannot_repair_goes_to_the_model_once() {
        let odd = "fig xyzzy 700 100 100 100 red\nwobble 3 4\n";
        let (ok, says, drew, asked) = drawn("scene-asks", &[&[PLACE, odd, THINGS, END], &["scene ilustracao\nfree red4 700 100 800 100 750 200\nline black 850 300 900 350\nend\ndone \"Agora sim.\"\n"]], &[]).await;
        assert_eq!((ok, says.as_str()), (true, "Agora sim."));
        assert!(drew.len() == 10 && drew.iter().position(|what| what == "left") == Some(9), "the app is left as it was after all of it: {drew:?}");
        assert!(asked.len() == 2 && asked[1].contains("fig xyzzy 700 100 100 100 red") && asked[1].contains("wobble 3 4") && !asked[1].contains("free green3"), "asked {} times", asked.len());
        // and what is still missing the user reads, also when the model says that all is well
        let (ok, says, _, asked) = drawn("scene-asks-once", &[&[PLACE, odd, THINGS, END], &["scene ilustracao\nfig xyzzy 700 100 100 100 red\nend\ndone \"Pronto.\"\n"]], &[]).await;
        assert!(!ok && says.contains("faltou xyzzy") && asked.len() == 2, "{says}");
    }

    #[tokio::test]
    async fn what_the_model_leaves_out_when_it_is_asked_is_still_missing() {
        let odd = "fig xyzzy 700 100 100 100 red\nfig plugh 400 100 100 100 red\n";
        for (name, then, missing) in [
            // one of the two, also in several pieces
            ("scene-one", "free red4 700 100 800 100 750 200\n", "faltou plugh"),
            ("scene-pieces", "free red4 700 100 800 100 750 150\nfree blue4 700 160 800 160 750 200\n", "faltou plugh"),
            // the other looks like one that is there already
            ("scene-like", "free red4 700 100 800 100 750 200\nfree red4 100 200 200 200 200 300 100 300\n", "faltou plugh"),
            ("scene-none", "", "faltou xyzzy, plugh"),
        ] {
            let then = format!("scene ilustracao\n{then}end\ndone \"Pronto.\"\n");
            let (ok, says, _, asked) = drawn(name, &[&[PLACE, odd, THINGS, END], &[&then]], &[]).await;
            assert!(!ok && says.contains(missing) && asked.len() == 2, "{name}: {says}");
        }
        let both = "scene ilustracao\nfree red4 700 100 800 100 750 200\nfree red4 400 100 500 100 450 200\nend\ndone \"Agora sim.\"\n";
        let (ok, says, _, _) = drawn("scene-both", &[&[PLACE, odd, THINGS, END], &[both]], &[]).await;
        assert!(ok && says == "Agora sim.", "{says}");
    }

    #[tokio::test]
    async fn half_a_drawing_is_never_called_done() {
        let (ok, says, _, _) = drawn("scene-half", &[&[PLACE, THINGS, "done \"Pronto.\"\n"]], &[]).await;
        assert!(!ok && says.contains("pela metade"), "{says}");
        // hands that do nothing here stop at the fourth
        let (ok, says, drew, asked) = drawn("scene-no-hands", &[&[PLACE, THINGS, END]], &[Fate::Refused; 40]).await;
        assert!(!ok && says.contains("Parei no meio do desenho") && asked.len() == 1, "{says}");
        assert!(drew.len() == 2 * GIVES_UP + 1 && drew.last().unwrap() == "left", "{drew:?}");
    }

    #[tokio::test]
    async fn an_answer_without_what_it_was_asked_for_is_no_success() {
        let odd = "fig xyzzy 700 100 100 100 red\n";
        for (name, then) in [("scene-owes", "done \"Pronto.\"\n"), ("scene-owes-says", "say \"Pronto.\"\n")] {
            let (ok, says, drew, asked) = drawn(name, &[&[PLACE, odd, THINGS, END], &[then]], &[]).await;
            assert!(!ok && says.contains("faltou xyzzy") && asked.len() == 2, "{name}: {says}");
            assert_eq!(drew.iter().filter(|what| *what == "left").count(), 1, "{name}");
        }
    }

    #[tokio::test]
    async fn where_the_app_does_not_get_ready_the_model_hears_so_and_goes_on_by_hand() {
        let (cli, mind) = crate::direct::tests::writes("scene-unready", &[&[PLACE, THINGS, END], &["press a"], &["done \"Feito à mão.\"\n"]], false);
        let (shared, seen, task) = crate::direct::tests::turn_of("scene-unready", "desenha", mind).await;
        DREW.take();
        FAKE.set(Some(Fake::new(&[Fate::Unready])));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        let asked: Vec<&str> = asked.lines().collect();
        assert!(ok && summary == "Feito à mão." && crate::daemon::tests::inputs(&seen) == 1, "{summary}");
        assert!(asked[1].contains("takes no scene now") && !asked[1].contains("This app takes a scene"), "{}", asked[1]);
        assert_eq!(DREW.take(), ["left"]);
    }

    #[tokio::test]
    async fn a_detail_that_is_too_small_is_left_out_and_a_thing_that_is_goes_missing() {
        let dot = Shape::Ellipse { at: Rect { x: 10.0, y: 10.0, w: 4.0, h: 4.0 }, paint: Paint::plain(INK) };
        let large = Shape::Ellipse { at: Rect { x: 10.0, y: 10.0, w: 90.0, h: 90.0 }, paint: Paint::plain(INK) };
        let mut cena = Cena {
            hand: Hand::Fake(Fake::new(&[])), area: AREA, before: None, now: None, is_strange: false, repaired: Duration::ZERO, kind: None, lines: Vec::new(), plan: Vec::new(), lost: Vec::new(), owed: Vec::new(), skipped: Vec::new(), title: None, background: true, over: false, missed_in_a_row: 0, drawn: 0, asked: false,
        };
        assert_eq!(cena.fitting(vec![large.clone(), dot.clone()], "sol", true), Some(vec![large.clone()]));
        assert_eq!(cena.skipped, [("sol".to_string(), 1)]);
        assert_eq!(cena.fitting(vec![dot.clone()], "sol", true), None);
        assert_eq!(cena.fitting(vec![large, dot], "uma caixa", false), None);
    }

    #[tokio::test]
    async fn a_scene_is_only_for_a_board_that_is_empty() {
        let pale = Color::new(Hue::Gray, 2);
        let stroke = Shape::Line { points: vec![(960.0, 700.0), (985.0, 720.0)], color: INK, smooth: false };
        let grid: Vec<Shape> = (1..10).map(|n| Shape::Line { points: vec![(100.0 * f64::from(n), 0.0), (100.0 * f64::from(n), 750.0)], color: pale, smooth: false }).collect();
        for (name, fake, takes) in [
            ("board-empty", Fake::new(&[]), true),
            ("board-welcome", Fake::new(&[]).with_welcome(), true),
            ("board-help", Fake::new(&[]).with(&[Shape::Text { at: (500.0, 25.0), text: "Para mover o quadro".into(), color: Color::new(Hue::Gray, 3), size: Size::Name }]), true),
            ("board-stroke", Fake::new(&[]).with(std::slice::from_ref(&stroke)), false),
            ("board-grid", Fake::new(&[]).with(&grid), false),
        ] {
            let (cli, mind) = crate::direct::tests::writes(name, &[&["done \"Pronto.\"\n"]], false);
            let (shared, _seen, task) = crate::direct::tests::turn_of(name, "desenha", mind).await;
            fake.shows();
            FAKE.set(Some(fake));
            let (_, ok, _) = crate::direto::tests::ends(&shared, task).await;
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            assert!(ok && asked.contains("This app takes a scene") == takes, "{name}");
        }
        // The welcome is gone when the app is ready, and only then is it sure what the board has.
        let (_cli, mind) = crate::direct::tests::writes("board-both", &[&[PLACE, THINGS, END], &["press a"], &["done \"Feito à mão.\"\n"]], false);
        let (shared, _seen, task) = crate::direct::tests::turn_of("board-both", "desenha", mind).await;
        DREW.take();
        let fake = Fake::new(&[]).with(&[Shape::Text { at: (500.0, 25.0), text: "algo no alto".into(), color: INK, size: Size::Name }]);
        fake.shows();
        FAKE.set(Some(fake));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        assert!(ok && summary == "Feito à mão.", "{summary}");
        assert_eq!(DREW.take(), ["left"], "nothing is drawn over it");
        // And with the welcome gone all of the scene is held against the empty board.
        let (cli, mind) = crate::direct::tests::writes("board-drawn", &[&[PLACE, THINGS, END]], false);
        let (shared, _seen, task) = crate::direct::tests::turn_of("board-drawn", "desenha", mind).await;
        let fake = Fake::new(&[]).with_welcome();
        FAKE.set(Some(fake));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        assert!(ok && summary == "Desenhei o lugar." && std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().count() == 1, "{summary}");
    }

    /// What the user has out of sight would come under the scene.
    #[tokio::test]
    async fn nothing_moves_the_view_while_a_scene_is_drawn_and_the_rest_of_the_task_comes_after_it() {
        let moves = "scroll 100 100 0 300\npress ctrl+0\ndrag 10 10 200 200\nclick 50 50\n";
        let (cli, mind) = crate::direct::tests::writes("scene-moves", &[&[PLACE, moves, THINGS, END], &["press ctrl+s\n"], &["done \"Desenhado e salvo.\"\n"]], false);
        let (shared, seen, task) = crate::direct::tests::turn_of("scene-moves", "desenha e salva", mind).await;
        DREW.take();
        FAKE.set(Some(Fake::new(&[])));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        assert!(ok && summary == "Desenhado e salvo.", "{summary}");
        let sent: Vec<_> = seen.lock().unwrap().iter().flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).collect();
        assert!(sent.len() == 1 && sent[0]["type"] == "key_combo", "only what came after it: {sent:?}");
        assert_eq!(DREW.take().len(), 8);
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        let second = asked.lines().nth(1).unwrap();
        assert!(second.contains("your scene is drawn") && second.contains("4 command(s)"), "{second}");
    }

    #[tokio::test]
    async fn a_stop_ends_a_drawing_at_once() {
        let (_cli, mind) = crate::direct::tests::writes("scene-stop", &[&[PLACE]], true);
        let (shared, _seen, task) = crate::direct::tests::turn_of("scene-stop", "desenha", mind).await;
        DREW.take();
        FAKE.set(Some(Fake::new(&[])));
        for _ in 0..200 {
            if DREW.with_borrow(Vec::len) == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(DREW.with_borrow(Vec::len), 2, "drawn while the model still writes");
        shared.lock().await.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, None);
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("a stop ends it").unwrap();
        assert_eq!(DREW.with_borrow(Vec::len), 2);
    }
}
