// SPDX-License-Identifier: GPL-3.0-or-later
//! A drawing in one answer: the model says what is where (`lume_dive_lines::scene`), the catalogue turns it into simple shapes, and the
//! hands draw them while the model still writes. Whether they came out is told by a picture of the screen, without a model.
//!
//! The picture proves that a shape is there, and not that the drawing is good. What it cannot tell is never taken for right.

use std::collections::HashSet;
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
use crate::lapis::{Lapis, Missed, SILENT};
use crate::scene::Scene;
use crate::trace;

/// So many shapes in a row that do not go out: the hands do not work here.
const GIVES_UP: usize = 4;
/// No picture of the board begins earlier after the last act. One that began at once was without a shape that was there in 15 of 20, and it
/// was on the screen within 61 ms (24/12/2026). Slower are a large background (133 ms) and the pencil with a fill (155 ms).
const SHOWN: Duration = Duration::from_millis(if cfg!(test) { 40 } else { 100 });
/// The picture that decides what is missing begins this long after the page told that it took the last act: twice the worst that was
/// measured, 141 ms from what it tells to the first picture with all of it (25/12/2026). See `Lapis::settles`. Nobody waits for this unless
/// something is not seen to be right, or was taken back.
const PAINTED: Duration = Duration::from_millis(if cfg!(test) { 150 } else { 300 });
/// So many shapes from the first that is missing up to the last one, and none of them seen: that is how a page looks that has not painted them yet.
const TAIL: usize = 3;
/// Two colours that are nearer than this are taken for one. A picture comes as a JPEG.
const ALIKE: f64 = 48.0;
/// The line around a shape is this wide at most, in points of the screen, with what a picture blurs.
const EDGE: f64 = 6.0;
/// A thing as wide as this part of the area belongs to the background, as long as nothing smaller came before it.
const WIDE: f64 = 0.6;
/// Under its bar an app may show a line of help, this high, until a tool is chosen.
const HELP: f64 = 40.0;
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

    /// So many of the last shapes can be taken back.
    fn takes_back(&self) -> usize {
        match self {
            Self::Lapis(lapis) => lapis.takes_back(),
            #[cfg(test)]
            Self::Fake(fake) => fake.takes_back(),
        }
    }

    async fn undo(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        match self {
            Self::Lapis(lapis) => lapis.undo(shared).await,
            #[cfg(test)]
            Self::Fake(fake) => fake.undo(),
        }
    }

    /// Whether the app has taken all that went out to it.
    async fn settles(&mut self, shared: &Arc<Mutex<SharedState>>) -> bool {
        match self {
            Self::Lapis(lapis) => lapis.settles(shared).await,
            #[cfg(test)]
            Self::Fake(_) => tests::is_painted().await,
        }
    }

    /// The app stopped to tell what it took, so nothing more goes out to it.
    fn is_stuck(&self) -> bool {
        match self {
            Self::Lapis(lapis) => lapis.is_stuck(),
            #[cfg(test)]
            Self::Fake(_) => false,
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
    /// The picture has too little of it to judge: other shapes cover it, or the paper is dark.
    Unknown,
    /// There is enough to judge, and some of it is as it should be and some is not.
    Unclear,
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

/// Why there is no scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoScene {
    /// The hands do not know the app in front, or nobody sees its board.
    App,
    /// Something is on its board already, and a scene fills all of it. A grid looks the same.
    Taken,
}

/// One drawing, from the picture before it to the one at its end.
pub(crate) struct Cena {
    hand: Hand,
    area: Area,
    before: Option<Photo>,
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
    /// When the hands did something to the board for the last time.
    acted: Option<Instant>,
    /// Shapes were taken back since the last picture.
    took_back: bool,
    /// Something was on the board once its welcome was gone.
    is_taken: bool,
}

impl Cena {
    pub(crate) async fn take(shared: &Arc<Mutex<SharedState>>, now: &CapturedFrame, scene: Option<Arc<Scene>>) -> Result<Self, NoScene> {
        let hand = Hand::sees(shared, scene).await.ok_or(NoScene::App)?;
        let area = under_the_pill(hand.area(shared).await, f64::from(now.logical_y));
        if area.w <= 0.0 || area.h <= 0.0 {
            return Err(NoScene::App);
        }
        let before = Photo::of(now.clone()).await;
        let (is_empty, welcome) = (before.as_ref().is_some_and(|before| before.is_blank(&Area { y: area.y + HELP, h: area.h - HELP, ..area })), hand.welcomes(&area));
        trace::emit("direct.board", json!({ "empty": is_empty, "welcome": welcome }));
        if !is_empty && !welcome {
            return Err(if before.is_some() { NoScene::Taken } else { NoScene::App });
        }
        Ok(Self {
            hand, area, before, kind: None, lines: Vec::new(), plan: Vec::new(), lost: Vec::new(), owed: Vec::new(), skipped: Vec::new(), title: None, background: true, over: false, missed_in_a_row: 0, drawn: 0, asked: false, acted: None, took_back: false, is_taken: false,
        })
    }

    pub(crate) fn height(&self) -> f64 {
        self.area.height()
    }

    /// Whether the model began to draw.
    pub(crate) fn began(&self) -> bool {
        self.kind.is_some()
    }

    /// Whether it did not begin because something was on the board.
    pub(crate) fn is_taken(&self) -> bool {
        self.is_taken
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
                    match self.blank(shared).await {
                        Ok(blank) => self.before = Some(blank),
                        Err(why) => {
                            self.is_taken = why == NoScene::Taken;
                            return Err(if self.is_taken { "something is on the board already, and it must stay in sight" } else { "no picture shows the board" }.into());
                        }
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
            for _ in 0..if self.plan.is_empty() { 0 } else { 2 } {
                self.looks(shared).await?;
                self.uncovers(shared).await?;
                if !self.draws_again(shared).await? {
                    break;
                }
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

    /// The board without a welcome or a line of help, for these go away with the first tool.
    async fn blank(&self, shared: &Arc<Mutex<SharedState>>) -> Result<Photo, NoScene> {
        const TRIES: usize = 4;
        let mut why = NoScene::App;
        for nth in 0..TRIES {
            if nth > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            }
            let Some(photo) = photo(shared).await else { continue };
            if photo.is_blank(&self.area) {
                return Ok(photo);
            }
            why = NoScene::Taken;
        }
        Err(why)
    }

    /// One shape, and once more at once when surely nothing of it is there: it is still its turn.
    async fn draw(&mut self, shared: &Arc<Mutex<SharedState>>, shape: &Shape) -> Result<Went, String> {
        let went = self.draws(shared, shape).await;
        self.acted = Some(Instant::now());
        went
    }

    async fn takes_back(&mut self, shared: &Arc<Mutex<SharedState>>) -> bool {
        let went = self.hand.undo(shared).await.is_ok();
        if went {
            (self.acted, self.took_back) = (Some(Instant::now()), true);
        }
        went
    }

    async fn draws(&mut self, shared: &Arc<Mutex<SharedState>>, shape: &Shape) -> Result<Went, String> {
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
                    if self.hand.is_stuck() {
                        return Err(why);
                    }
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

    /// Takes a picture and holds the plan against it.
    ///
    /// The page paints a shape some time after it went out, and that may be seconds when there are many. So what is not seen to be right is
    /// only missing, odd or in doubt when a picture says it that begins once the page has taken all. `Err`: it does not tell that, so nobody
    /// knows what is there, and nothing is drawn again nor taken back.
    async fn looks(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
        let seems_bad = |planned: &Planned| matches!(planned.sight, Sight::Wrong | Sight::Unclear) && planned.went != Went::Nothing;
        if std::mem::take(&mut self.took_back) {
            // An early picture would show what was taken back as if it were there.
            self.settles(shared).await?;
            self.looks_once(shared).await;
        } else {
            self.rests(SHOWN).await;
            self.looks_once(shared).await;
            if !self.plan.iter().any(seems_bad) {
                return Ok(());
            }
            let first: Vec<_> = self.plan.iter().map(|planned| (planned.sight, planned.there_is)).collect();
            self.settles(shared).await?;
            self.looks_once(shared).await;
            for (planned, first) in self.plan.iter_mut().zip(first).filter(|(_, first)| first.0 == Sight::Right) {
                (planned.sight, planned.there_is) = first;
            }
        }
        let mut tail: Vec<&mut Planned> = self.plan.iter_mut().rev().take_while(|planned| planned.sight != Sight::Right).filter(|planned| planned.went != Went::Nothing).collect();
        tail.truncate(tail.iter().rposition(|planned| planned.is_missing()).map_or(0, |first| first + 1));
        if tail.len() >= TAIL {
            // Those that are missing are told, and not drawn again.
            tail.into_iter().filter(|planned| planned.is_missing()).for_each(|planned| planned.there_is = None);
        }
        Ok(())
    }

    /// Until the page has taken all, and had the time to paint it.
    async fn settles(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
        if !self.hand.settles(shared).await {
            return Err(SILENT.into());
        }
        self.acted = Some(Instant::now());
        self.rests(PAINTED).await;
        Ok(())
    }

    /// Until it is so long since the last act.
    async fn rests(&self, long: Duration) {
        if let Some(acted) = self.acted {
            tokio::time::sleep_until((acted + long).into()).await;
        }
    }

    async fn looks_once(&mut self, shared: &Arc<Mutex<SharedState>>) {
        #[cfg(test)]
        tests::LOOKS.set(tests::LOOKS.get() + 1);
        let began = Instant::now();
        let after = self.acted.map(|acted| acted.elapsed().as_millis() as u64);
        let photo = photo(shared).await;
        let shot = began.elapsed();
        self.judges(photo);
        // Each by its place in the plan, and whether something of it is there.
        let wrong: Vec<_> = self.plan.iter().enumerate().filter(|(_, planned)| planned.sight == Sight::Wrong).map(|(at, planned)| (at, planned.there_is)).collect();
        let unclear: Vec<_> = self.plan.iter().enumerate().filter(|(_, planned)| planned.sight == Sight::Unclear).map(|(at, _)| at).collect();
        trace::emit("direct.scene.look", json!({ "after_ms": after, "shot_ms": shot.as_millis() as u64, "judge_ms": (began.elapsed() - shot).as_millis() as u64, "shapes": self.plan.len(), "wrong": wrong, "unclear": unclear }));
    }

    fn judges(&mut self, photo: Option<Photo>) {
        let (Some(before), Some(now)) = (&self.before, &photo) else {
            for planned in &mut self.plan {
                // Without a picture nothing is known of any of them.
                (planned.sight, planned.there_is) = if planned.went == Went::Nothing { (Sight::Wrong, Some(false)) } else { (Sight::Unclear, None) };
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
                // Of what went out in part there may be something that the picture does not show, as a line without its fill.
                _ if planned.went == Went::InPart => came(&there, at, &sights, &is_there, before, now, &letter).filter(|is_there| *is_there),
                _ => came(&there, at, &sights, &is_there, before, now, &letter),
            });
            if planned.went != Went::Out && sights[at] != Sight::Right {
                sights[at] = Sight::Wrong;
            }
        }
        for ((planned, sight), there_is) in self.plan.iter_mut().zip(sights).zip(is_there) {
            (planned.sight, planned.there_is) = (sight, there_is);
        }
    }

    /// Draws what is surely not on the board, where nothing that came after it touches it: it comes out on top of all. The last one is
    /// taken back first when something else came of it. Whether there was something to draw.
    async fn draws_again(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<bool, String> {
        let odd = self.last().filter(|at| self.plan[*at].sight == Sight::Wrong && self.plan[*at].there_is == Some(true));
        if let Some(at) = odd
            && self.takes_back(shared).await
        {
            self.looks(shared).await?;
            if !self.plan[at].is_gone() {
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

    /// Takes back what lies on a missing shape, one undo for each that a picture shows to be there, so that it can be drawn in its turn.
    /// Whether they went is told by a picture again.
    async fn uncovers(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
        let on_top: Vec<usize> = (0..self.plan.len()).filter(|at| self.plan[*at].is_missing()).flat_map(|at| self.on_it(at)).collect();
        let Some(lowest) = on_top.into_iter().map(|at| self.plan[at].nth).min() else { return Ok(()) };
        let above: Vec<&Planned> = self.plan.iter().filter(|planned| planned.nth >= lowest && !planned.is_gone()).collect();
        if above.iter().any(|planned| planned.sight != Sight::Right) {
            return Ok(());
        }
        let (undos, began) = (above.len(), Instant::now());
        // All of them or none: what is taken back and does not come again is lost.
        if undos > self.hand.takes_back() {
            return Ok(());
        }
        for _ in 0..undos {
            if !self.takes_back(shared).await {
                break;
            }
        }
        let ms = began.elapsed().as_millis() as u64;
        let looked = self.looks(shared).await;
        trace::emit("direct.scene.back", json!({ "undos": undos, "undos_ms": ms, "all_ms": began.elapsed().as_millis() as u64 }));
        looked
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
        self.looks(shared).await?;
        if self.draws_again(shared).await? {
            self.looks(shared).await?;
        }
        let count = |sight| self.plan.iter().filter(|planned| planned.sight == sight).count();
        trace::emit(
            "direct.scene",
            json!({
                "kind": format!("{:?}", self.kind), "lines": self.lines.len(), "lost": self.lost.len(), "shapes": self.plan.len(), "drawn": self.drawn,
                "right": count(Sight::Right), "wrong": count(Sight::Wrong), "unknown": count(Sight::Unknown), "unclear": count(Sight::Unclear), "asked": self.asked,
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
        // Who could not see it does not say that it is done.
        let proven = self.plan.iter().filter(|planned| planned.sight == Sight::Right).count();
        if proven * 2 < self.plan.len() || self.plan.iter().any(|planned| planned.sight == Sight::Unclear) {
            return (false, "Desenhei, mas não consegui conferir tudo pela foto: olhe se está como você quer.".into());
        }
        (true, done)
    }
}

/// The lower edge of the pill of Dive and some room, from the top of the screen. And how wide the window of the pill is, in the middle,
/// unless the user moved it.
const PILL: f64 = 92.0;
const PILL_WIDE: f64 = 524.0;
/// The same with what hangs under it while a request goes on, how to stop it and what comes next in up to four lines, and with the shadows. It
/// is the whole of that window as long as nothing longer is in it, see `panel.rs` of `lume-dive`.
const PILL_HANGS: f64 = 184.0;
/// And of the pill with its shadow alone.
const PILL_SHADE: f64 = 112.0;

/// Whether a pixel is one of the pill, see [`Photo::pill`].
fn is_in((across, down): &(std::ops::Range<u32>, u32), x: i32, y: i32) -> bool {
    u32::try_from(x).is_ok_and(|x| across.contains(&x)) && u32::try_from(y).is_ok_and(|y| y < *down)
}

/// What the pill of Dive leaves of `area`, on a screen that begins at `top`. A window that fills the screen has its board under it.
fn under_the_pill(area: Area, top: f64) -> Area {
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
            () => Sight::Unclear,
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
            if matches!(inside, Sight::Unknown | Sight::Unclear) {
                let line = if paint.line == paint.fill { Sight::Unknown } else { on_the_line(paint.line) };
                return if line == Sight::Unknown { inside } else { line };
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
                Some(_) => Sight::Unclear,
                None => Sight::Unknown,
            }
        }
    }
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
pub(crate) struct Photo {
    pixels: RgbImage,
    x: f64,
    y: f64,
    /// Pixels in a point.
    scale: f64,
}

impl Photo {
    /// Whether the same is drawn about `at`, over a word and less than two lines. One short word in the place of another is a few pixels.
    /// What the pill says beside it does not count.
    pub(crate) fn is_alike_around(&self, now: &Self, (x, y): Point) -> bool {
        /// Two pictures of one screen are the same to the last bit but where something beside it changed.
        const OTHER: f64 = 40.0;
        const FEW: usize = 3;
        let rect = Rect { x: x - 60.0, y: y - 12.0, w: 120.0, h: 24.0 };
        let (Some((cx, cy)), true) = (self.pixel((x, y)), self.scale == now.scale) else { return false };
        let (wide, high) = ((rect.w / 2.0 * self.scale) as i32, (rect.h / 2.0 * self.scale) as i32);
        let pill = self.pill(now, Some((x, y)));
        // A point under it stands or falls by what is there.
        let is_beside = !is_in(&pill, cx, cy);
        let there = (-high..=high).flat_map(|dy| (-wide..=wide).map(move |dx| (cx + dx, cy + dy)));
        there.filter(|&(x, y)| !(is_beside && is_in(&pill, x, y))).filter(|&(x, y)| match (self.get(x, y), now.get(x, y)) {
            (Some(was), Some(is)) => far(was, is) > OTHER,
            (None, None) => false,
            _ => true,
        }).take(FEW + 1).count() <= FEW
    }

    /// Whether nothing changed in `rect` but a caret that blinks, and the pill of Dive, which says something else all the time. A caret that
    /// went on to another place is a change.
    /// `at` is what it is about.
    pub(crate) fn is_still(&self, now: &Self, rect: Rect, at: Point) -> bool {
        self.is_still_beside(now, rect, &[], &self.pill(now, Some(at)))
    }

    /// The places of `rect` that are other than in `now`, in cells of [`Self::CELL`] pixels, added to `cells`.
    pub(crate) fn moves(&self, now: &Self, rect: Rect, cells: &mut HashSet<(u32, u32)>) {
        let Some((across, down)) = self.pixels_of(rect).filter(|_| self.pixels.dimensions() == now.pixels.dimensions()) else { return };
        let pill = self.pill(now, None);
        for (x, y) in down.flat_map(|y| across.clone().map(move |x| (x, y))).filter(|(x, y)| *y >= pill.1 || !pill.0.contains(x)) {
            if far(self.pixels.get_pixel(x, y).0, now.pixels.get_pixel(x, y).0) > Self::ABOUT {
                cells.insert((x / Self::CELL, y / Self::CELL));
            }
        }
    }

    /// The boxes about what moves, in pixels: what is close to each other moves together, and what is apart, as a sign beside a message and a
    /// line in the head of the talk, does not.
    pub(crate) fn boxes_of(mut cells: HashSet<(u32, u32)>) -> Vec<[u32; 4]> {
        const NEAR: u32 = 3;
        let mut boxes = Vec::new();
        while let Some(first) = cells.iter().next().copied() {
            cells.remove(&first);
            let (mut next, mut area) = (vec![first], [first.0, first.1, first.0, first.1]);
            while let Some((x, y)) = next.pop() {
                area = [area[0].min(x), area[1].min(y), area[2].max(x), area[3].max(y)];
                for close in (y.saturating_sub(NEAR)..=y + NEAR).flat_map(|y| (x.saturating_sub(NEAR)..=x + NEAR).map(move |x| (x, y))) {
                    if cells.remove(&close) {
                        next.push(close);
                    }
                }
            }
            // And one cell more on each side.
            boxes.push([area[0].saturating_sub(1) * Self::CELL, area[1].saturating_sub(1) * Self::CELL, (area[2] + 2) * Self::CELL, (area[3] + 2) * Self::CELL]);
        }
        boxes
    }

    const CELL: u32 = 16;
    /// What is about a caret, in a picture that was packed.
    const ABOUT: f64 = 12.0;

    /// How far across and down the pill of Dive goes. Once it says something else than in `now` it is of another width, and so is its shadow,
    /// and what hangs under it may be another one too. As long as it says the same all that is beside it is of the window.
    /// Where the act is for something `at` a place under it, only the shadow is left out.
    fn pill(&self, now: &Self, at: Option<Point>) -> (std::ops::Range<u32>, u32) {
        let middle = self.x + f64::from(self.pixels.width()) / self.scale / 2.0;
        let down_to = |high: f64| self.pixels_of(Rect { x: middle - PILL_WIDE / 2.0, y: self.y, w: PILL_WIDE, h: high }).map_or((0..0, 0), |(across, down)| (across, down.end));
        const OTHER_WORDS: usize = 200;
        let pill = down_to(PILL);
        let is_other = self.pixels.dimensions() == now.pixels.dimensions()
            // More than a caret: other words in the pill are some thousand points.
            && (0..pill.1).flat_map(|y| pill.0.clone().map(move |x| (x, y))).filter(|(x, y)| far(self.pixels.get_pixel(*x, *y).0, now.pixels.get_pixel(*x, *y).0) > Self::ABOUT).take(OTHER_WORDS + 1).count() > OTHER_WORDS;
        match at.and_then(|at| self.pixel(at)) {
            _ if !is_other => pill,
            Some((x, y)) if is_in(&down_to(PILL_HANGS), x, y) => down_to(PILL_SHADE),
            _ => down_to(PILL_HANGS),
        }
    }

    fn pixels_of(&self, rect: Rect) -> Option<(std::ops::Range<u32>, std::ops::Range<u32>)> {
        let (wide, high) = self.pixels.dimensions();
        let place = |x: f64, from: f64, most: u32| ((x - from) * self.scale).clamp(0.0, f64::from(most)) as u32;
        let across = place(rect.x, self.x, wide)..place(rect.x + rect.w, self.x, wide);
        let down = place(rect.y, self.y, high)..place(rect.y + rect.h, self.y, high);
        (!across.is_empty() && !down.is_empty()).then_some((across, down))
    }

    /// The same, whatever happens in `boxes`.
    pub(crate) fn is_still_but(&self, now: &Self, rect: Rect, boxes: &[[u32; 4]]) -> bool {
        self.is_still_beside(now, rect, boxes, &self.pill(now, None))
    }

    fn is_still_beside(&self, now: &Self, rect: Rect, boxes: &[[u32; 4]], pill: &(std::ops::Range<u32>, u32)) -> bool {
        const OTHER: f64 = 40.0;
        const CARET: (f64, f64) = (4.0, 30.0);
        const PACKED: (f64, f64) = (24.0, 56.0);
        if self.scale != now.scale || self.pixels.dimensions() != now.pixels.dimensions() {
            return false;
        }
        let Some((across, down)) = self.pixels_of(rect) else { return false };
        // Of what differs by more than that: how wide and how high it is.
        let mut found = [(OTHER, CARET, None::<[u32; 4]>), (Self::ABOUT, PACKED, None)];
        for (x, y) in down.flat_map(|y| across.clone().map(move |x| (x, y))) {
            let (was, is) = (self.pixels.get_pixel(x, y).0, now.pixels.get_pixel(x, y).0);
            if was == is || y < pill.1 && pill.0.contains(&x) || boxes.iter().any(|[x0, y0, x1, y1]| (*x0..*x1).contains(&x) && (*y0..*y1).contains(&y)) {
                continue;
            }
            let apart = far(was, is);
            for (least, _, area) in &mut found {
                if apart > *least {
                    let [x0, y0, x1, y1] = area.unwrap_or([x, y, x, y]);
                    *area = Some([x0.min(x), y0.min(y), x1.max(x), y1.max(y)]);
                }
            }
        }
        found.iter().all(|(_, most, area)| area.is_none_or(|[x0, y0, x1, y1]| f64::from(x1 - x0 + 1) <= most.0 * self.scale.max(1.0) && f64::from(y1 - y0 + 1) <= most.1 * self.scale.max(1.0)))
    }

    /// Whether `rect` shows about the same, made small: a caret that blinks and a clock are none of it, a line that came is.
    pub(crate) fn is_alike(&self, now: &Self, rect: Rect) -> bool {
        const CELL: f64 = 16.0;
        const OTHER: f64 = 6.0;
        const FEW: usize = 2;
        let (across, down) = ((rect.w / CELL) as i32, (rect.h / CELL) as i32);
        if self.scale != now.scale || across < 1 || down < 1 {
            return false;
        }
        let mean = |photo: &Self, (column, row): (i32, i32)| {
            let (left, top) = photo.pixel((rect.x + f64::from(column) * CELL, rect.y + f64::from(row) * CELL))?;
            let side = (CELL * photo.scale).max(1.0) as i32;
            let all: Vec<[u8; 3]> = (0..side).flat_map(|dy| (0..side).map(move |dx| (left + dx, top + dy))).filter_map(|(x, y)| photo.get(x, y)).collect();
            Some(all.iter().map(|pixel| pixel.iter().map(|part| f64::from(*part)).sum::<f64>() / 3.0).sum::<f64>() / all.len().max(1) as f64)
        };
        let (mut both, mut others) = (0, 0);
        let pill = self.pill(now, None);
        // Also of a cell that it covers in part.
        let is_of_the_pill = |(column, row): (i32, i32)| {
            let at = |column: i32, row: i32| self.pixel((rect.x + f64::from(column) * CELL, rect.y + f64::from(row) * CELL));
            [(0, 0), (1, 0), (0, 1), (1, 1)].into_iter().filter_map(|(dx, dy)| at(column + dx, row + dy)).any(|(x, y)| is_in(&pill, x, y))
        };
        for cell in (0..down).flat_map(|row| (0..across).map(move |column| (column, row))).filter(|cell| !is_of_the_pill(*cell)) {
            match (mean(self, cell), mean(now, cell)) {
                (Some(was), Some(is)) => (both, others) = (both + 1, others + usize::from((was - is).abs() > OTHER)),
                (None, None) => {}
                _ => return false,
            }
        }
        // What is on neither of them was not compared.
        both > 0 && others <= FEW
    }

    pub(crate) async fn of(frame: CapturedFrame) -> Option<Self> {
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
    #[cfg(test)]
    tests::paints(Instant::now());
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
        /// So long after a shape the screen shows it.
        static LATE: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
        /// Pictures that were held against the plan.
        pub(super) static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// The hands draw a polygon corner by corner, and no undo takes it back whole.
        static CORNERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// So long the page is at each shape, one after the other.
        static EACH: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
        /// The page never tells that it took all.
        static STUCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// It tells so at once, and paints when it can.
        static HASTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static COMING: std::cell::RefCell<Vec<(Instant, RgbImage)>> = const { std::cell::RefCell::new(Vec::new()) };
        /// No picture can be read.
        static BLIND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// The most that the page was behind.
        static BEHIND: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
        pub(crate) static DREW: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    const AREA: Area = Area { x: 100.0, y: 100.0, w: 600.0, h: 450.0 };

    /// Puts on the screen what the page has painted by `now`.
    pub(super) fn paints(now: Instant) {
        let shown = COMING.with_borrow_mut(|coming| {
            let due = coming.iter().take_while(|(due, _)| *due <= now).count();
            coming.drain(..due).last()
        });
        // Only what is seen is made to a picture: that takes longer than the hands do, and the page would never be behind.
        if let Some((_, paper)) = shown {
            use base64::Engine;
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90).encode_image(&paper).unwrap();
            let base64 = if BLIND.get() { String::new() } else { base64::engine::general_purpose::STANDARD.encode(bytes) };
            crate::capture::PICTURE.set(Some(CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, base64, ..CapturedFrame::default() }));
        }
    }

    /// As `Lapis::settles`: once the page has taken the last shape.
    pub(super) async fn is_painted() -> bool {
        if STUCK.get() {
            return false;
        }
        if HASTY.get() {
            return true;
        }
        if let Some(last) = COMING.with_borrow(|coming| coming.last().map(|(due, _)| *due)) {
            tokio::time::sleep_until(last.into()).await;
        }
        true
    }

    /// Hands with a paper of their own, which is what a picture of the screen shows.
    pub(crate) struct Fake {
        paper: RgbImage,
        /// The paper before each shape that is on it.
        undos: Vec<RgbImage>,
        since_a_polygon: usize,
        /// The app says that its board is empty. What it shows for that goes away when the app gets ready.
        pub(super) welcome: bool,
        /// What becomes of each shape that is drawn, from the first on. After these all is well.
        fate: std::collections::VecDeque<Fate>,
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) enum Fate {
        Fine,
        /// It says so, and it is there in another colour.
        Odd,
        /// It says so, and only the left half of it is there.
        Half,
        /// It says so, and nothing is there.
        Lost,
        /// It says that nothing went out.
        Refused,
        /// The app does not even get ready.
        Unready,
    }

    impl Fake {
        pub(crate) fn new(fate: &[Fate]) -> Self {
            let fake = Self { paper: RgbImage::from_pixel(800, 600, image::Rgb([255; 3])), undos: Vec::new(), since_a_polygon: 0, welcome: false, fate: fate.iter().copied().collect() };
            COMING.take();
            fake.shows();
            // It stands there before anybody asks for a drawing.
            paints(Instant::now() + LATE.get() + EACH.get());
            fake
        }

        fn shows(&self) {
            let due = COMING.with_borrow(|coming| coming.last().map(|(due, _)| *due)).into_iter().chain([Instant::now() + LATE.get()]).max().unwrap() + EACH.get();
            COMING.with_borrow_mut(|coming| coming.push((due, self.paper.clone())));
            BEHIND.set(BEHIND.get().max(due.saturating_duration_since(Instant::now())));
            if LATE.get().is_zero() && EACH.get().is_zero() {
                paints(Instant::now());
            }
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
            self.since_a_polygon = if word == "polygon" { 0 } else { self.since_a_polygon + 1 };
            DREW.with_borrow_mut(|drew| drew.push(word));
            if fate != Fate::Lost {
                self.undos.push(self.paper.clone());
                THERE.with_borrow_mut(|there| there.push(shape.clone()));
                let mut shape = on_screen(shape, area);
                if let (Fate::Odd, Shape::Polygon { paint, .. }) = (fate, &mut shape) {
                    *paint = Paint::plain(Color::new(Hue::Purple, 5));
                }
                let was = (fate == Fate::Half).then(|| self.paper.clone());
                paint(&mut self.paper, &shape);
                if let Some(was) = was {
                    let place = around(&shape, &letter);
                    self.paper.enumerate_pixels_mut().filter(|(x, ..)| f64::from(*x) > place.x + place.w / 2.0).for_each(|(x, y, pixel)| *pixel = *was.get_pixel(x, y));
                }
            }
            self.shows();
            Ok(())
        }

        /// As `Lapis::takes_back`: a polygon that went corner by corner ends it.
        pub(super) fn takes_back(&self) -> usize {
            if CORNERS.get() { self.since_a_polygon } else { self.undos.len() }
        }

        pub(super) fn undo(&mut self) -> Result<(), Missed> {
            if CORNERS.get() {
                self.since_a_polygon = self.since_a_polygon.checked_sub(1).ok_or_else(|| Missed { nothing: true, why: "the last thing is a polygon".into() })?;
            }
            DREW.with_borrow_mut(|drew| drew.push("undo".into()));
            assert!(!self.undos.is_empty(), "an undo of what was there before this drawing");
            if let Some(last) = self.undos.pop() {
                THERE.with_borrow_mut(Vec::pop);
                self.paper = last;
            }
            self.shows();
            Ok(())
        }
    }

    pub(crate) fn letter(size: Size) -> f64 {
        if size == Size::Title { 28.0 } else { 20.0 }
    }

    /// `shape` as an app would show it.
    pub(crate) fn paint(paper: &mut RgbImage, shape: &Shape) {
        let near = around(shape, &letter);
        let off = HEAD + 2.0;
        let of = |from: f64, size: f64, most: u32| ((from - off).max(0.0) as u32).min(most)..((from + size + off).max(0.0) as u32 + 1).min(most);
        let (wide, high) = paper.dimensions();
        for (x, y) in of(near.y, near.h, high).flat_map(|y| of(near.x, near.w, wide).map(move |x| (x, y))) {
            let depth = depth(shape, (f64::from(x), f64::from(y)), &letter);
            let color = match shape {
                Shape::Ellipse { paint, .. } | Shape::Rectangle { paint, .. } | Shape::Polygon { paint, .. } if depth > -1.0 => if depth < 1.0 { paint.line } else { paint.fill },
                Shape::Line { color, .. } | Shape::Arrow { color, .. } if depth > -1.5 => *color,
                // strokes of letters
                Shape::Text { color, .. } if depth > 3.0 && x % 5 < 2 => *color,
                _ => continue,
            };
            paper.put_pixel(x, y, image::Rgb(color.rgb()));
        }
    }

    #[test]
    fn a_place_is_compared_and_the_rest_of_the_screen_is_not() {
        // Two short words as an app of 13 points draws them, five by seven, one pixel to a stroke.
        const SIM: [&str; 7] = [".###..#......", "#.........#.#", "#.....#..#.#.#", ".##...#..#.#.#", "...#..#..#.#.#", "...#..#..#.#.#", "###...#..#.#.#"];
        const NAO: [&str; 7] = ["#...#..#.#....", "##..#.#.#.....", "#.#.#..###..##", "#.#.#.#..#.#.#", "#..##.#..#.#.#", "#..##.#..#.#.#", "#...#..###..##"];
        let photo = |words: &[(u32, u32, [&str; 7])]| {
            let mut pixels = RgbImage::from_pixel(800, 600, image::Rgb([250; 3]));
            for (x, y, word) in words {
                for (dy, line) in (0u32..).zip(word) {
                    for (dx, dot) in (0u32..).zip(line.chars()) {
                        if dot == '#' {
                            pixels.put_pixel(x + dx, y + dy, image::Rgb([30; 3]));
                        }
                    }
                }
            }
            // As the screen comes: made to a picture that loses a little.
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 85).encode_image(&pixels).unwrap();
            Photo { pixels: image::load_from_memory(&bytes).unwrap().to_rgb8(), x: 0.0, y: 0.0, scale: 1.0 }
        };
        let at = (107.0, 103.0);
        let was = photo(&[(100, 100, SIM)]);
        assert!(was.is_alike_around(&photo(&[(100, 100, SIM)]), at) && was.is_alike_around(&photo(&[(100, 100, SIM), (600, 400, NAO)]), at));
        assert!(!was.is_alike_around(&photo(&[(100, 100, NAO)]), at), "one short word for another");
        assert!(!was.is_alike_around(&photo(&[]), at) && !was.is_alike_around(&photo(&[(100, 100, SIM), (600, 400, NAO)]), (607.0, 403.0)));
        assert!(!was.is_alike_around(&was, (5000.0, 5000.0)), "what is not on the picture is not known");
        // All of a window: a few letters are the caret and the clock, lines of them are not.
        let window = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };
        let many: Vec<_> = (0..12).map(|i| (100 + 16 * i, 300, NAO)).collect();
        assert!(was.is_alike(&photo(&[(100, 100, SIM)]), window) && !was.is_alike(&photo(&many), window));
        assert!(!was.is_alike(&was, Rect { x: 2000.0, ..window }), "a window on another screen is on no picture");
        let half = Photo { pixels: RgbImage::from_pixel(400, 600, image::Rgb([250; 3])), x: 0.0, y: 0.0, scale: 1.0 };
        assert!(!was.is_alike(&half, window), "and what only one of them has is not the same");
    }

    /// The tabs of a browser that fills the screen are beside what hangs under the pill, and that says something else at each step.
    #[test]
    fn what_the_dive_says_of_itself_is_no_change_of_the_window() {
        let photo = |blocks: &[[u32; 4]]| {
            let mut pixels = RgbImage::from_pixel(1200, 800, image::Rgb([250; 3]));
            for [x, y, wide, high] in blocks {
                (*y..y + high).flat_map(|y| (*x..x + wide).map(move |x| (x, y))).for_each(|(x, y)| pixels.put_pixel(x, y, image::Rgb([30; 3])));
            }
            Photo { pixels, x: 0.0, y: 0.0, scale: 1.0 }
        };
        // The pill as it waits, and as it clicks: wider, with its shadow, and once more with another line under it.
        let (waits, clicks, one, three) = ([500, 44, 200, 40], [480, 44, 240, 54], [391, 93, 418, 32], [391, 93, 418, 68]);
        let tabs = Rect { x: 0.0, y: 78.0, w: 1200.0, h: 28.0 };
        let window = Rect { x: 0.0, y: 72.0, w: 1200.0, h: 728.0 };
        for (name, now, stands) in [
            ("nothing", vec![waits, one], true),
            ("the-shadow", vec![clicks, one], true),
            ("another-line", vec![clicks, three], true),
            ("a-tab-beside", vec![waits, one, [150, 84, 40, 12]], false),
            ("a-tab-and-the-pill", vec![clicks, three, [900, 84, 40, 12]], false),
            // As long as the pill says the same nothing is taken for the Dive.
            ("under-it", vec![waits, one, [840, 95, 20, 11]], false),
        ] {
            let (was, now) = (photo(&[waits, one]), photo(&now));
            assert_eq!(was.is_still(&now, tabs, (900.0, 92.0)), stands, "{name}");
            assert_eq!(was.is_alike_around(&now, (170.0, 90.0)), name != "a-tab-beside", "{name}: where nothing is listed");
        }
        let was = photo(&[waits, one]);
        // A row down there, and its name in the middle: it is seen where the act is for that place, and not where it is for one beside it.
        let (row, name) = (Rect { y: 128.0, ..tabs }, [560, 136, 60, 12]);
        assert!(!was.is_still(&photo(&[clicks, one, name]), row, (600.0, 142.0)), "the target itself is another one");
        assert!(was.is_still(&photo(&[clicks, one]), row, (600.0, 142.0)) && was.is_still(&photo(&[clicks, three]), row, (150.0, 142.0)), "only the Dive said something else");
        assert!(was.is_alike(&photo(&[clicks, three]), window) && !was.is_alike(&photo(&[clicks, one, [391, 200, 418, 40]]), window), "all of the window");
        assert!(!was.is_still(&photo(&[clicks, one, [500, 210, 60, 12]]), Rect { y: 200.0, ..tabs }, (600.0, 214.0)), "further down it is of the page");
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
        let cena = empty_board();
        for (from, to) in [((200.0, 300.0), (600.0, 300.0)), ((600.0, 300.0), (200.0, 300.0)), ((400.0, 100.0), (400.0, 600.0)), ((400.0, 600.0), (400.0, 100.0)), ((200.0, 200.0), (600.0, 500.0)), ((200.0, 500.0), (600.0, 200.0))] {
            let shapes = cena.shapes(Part::Arrow { from, to, text: Some("sobe devagar".into()) }, Kind::Illustration).unwrap();
            let [arrow, name] = [0, 1].map(|at| on_screen(&shapes[at], &AREA));
            assert!(outline(&arrow).iter().all(|point| depth(&name, *point, &letter) < 0.0), "{from:?} {to:?}: {name:?}");
            let Shape::Text { at, .. } = &shapes[1] else { panic!("{name:?}") };
            let off = (at.0 - (from.0 + to.0) / 2.0).hypot(at.1 - (from.1 + to.1) / 2.0);
            assert!(off < 200.0, "{off}");
        }
    }

    /// One that takes a drawing, and has none on it.
    pub(crate) fn empty_board() -> Cena {
        Cena {
            hand: Hand::Fake(Fake::new(&[])), area: AREA, before: None, kind: None, lines: Vec::new(), plan: Vec::new(), lost: Vec::new(), owed: Vec::new(), skipped: Vec::new(), title: None, background: true, over: false, missed_in_a_row: 0, drawn: 0, asked: false, acted: None, took_back: false, is_taken: false,
        }
    }

    /// What the user reads at the end of a drawing by a model that writes `replies`, with hands of this `fate`, and what it was asked.
    async fn drawn(name: &str, replies: &[&[&str]], fate: &[Fate]) -> (bool, String, Vec<String>, Vec<String>) {
        let (cli, mind) = crate::direct::tests::writes(name, replies, false);
        let (shared, seen, task) = crate::direct::tests::turn_of(name, "desenha", mind).await;
        DREW.take();
        // The task has not begun yet, and this is the screen that it finds.
        FAKE.set(Some(Fake::new(fate)));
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

    #[test]
    fn a_scene_is_drawn_and_looked_at_in_one_answer() {
        crate::daemon::tests::stack::stays_within("cena::a_scene_is_drawn_and_looked_at_in_one_answer", a_scene_is_drawn_and_looked_at_in_one_answer_now);
    }

    async fn a_scene_is_drawn_and_looked_at_in_one_answer_now() {
        // in pieces, as it comes
        let (ok, says, drew, asked) = drawn("scene-whole", &[&[PLACE, &THINGS[..30], &THINGS[30..], END]], &[]).await;
        assert_eq!((ok, says.as_str()), (true, "Desenhei o lugar."), "{drew:?}");
        assert_eq!(drew, ["polygon", "polygon", "polygon", "line", "arrow", "text", "text", "left"], "in the order of the lines, each once");
        assert!(asked.len() == 1 && asked[0].contains("This app takes a scene. Its free area is 1000 wide and 750 high."), "{asked:?}");
    }

    #[test]
    fn every_figure_of_the_catalogue_comes_out_of_a_scene() {
        crate::daemon::tests::stack::stays_within("cena::every_figure_of_the_catalogue_comes_out_of_a_scene", every_figure_of_the_catalogue_comes_out_of_a_scene_now);
    }

    async fn every_figure_of_the_catalogue_comes_out_of_a_scene_now() {
        for (nth, names) in figuras::names().chunks(12).enumerate() {
            let lines: String = names.iter().enumerate().map(|(i, name)| format!("fig {name} {} {} 200 180 red4\n", 20 + i % 4 * 250, 20 + i / 4 * 240)).collect();
            let (ok, says, _, asked) = drawn(&format!("scene-figures-{nth}"), &[&["scene ilustracao\n", &lines, END]], &[]).await;
            assert!(ok && asked.len() == 1, "{names:?}: {says}");
        }
    }

    #[test]
    fn what_is_not_there_is_drawn_again_without_a_model() {
        crate::daemon::tests::stack::stays_within("cena::what_is_not_there_is_drawn_again_without_a_model", what_is_not_there_is_drawn_again_without_a_model_now);
    }

    async fn what_is_not_there_is_drawn_again_without_a_model_now() {
        is_drawn_again(0, 0).await;
    }

    /// What was taken back is in a picture that comes too early, as if it were there still, and would never come again.
    #[test]
    fn what_is_taken_back_comes_again_once_when_the_page_paints_late() {
        crate::daemon::tests::stack::stays_within("cena::what_is_taken_back_comes_again_once_when_the_page_paints_late", what_is_taken_back_comes_again_once_when_the_page_paints_late_now);
    }

    async fn what_is_taken_back_comes_again_once_when_the_page_paints_late_now() {
        is_drawn_again(100, 0).await;
    }

    /// The page is far behind, and one that is really lost still comes once.
    #[test]
    fn what_is_not_there_is_drawn_again_once_on_a_page_that_is_seconds_behind() {
        crate::daemon::tests::stack::stays_within("cena::what_is_not_there_is_drawn_again_once_on_a_page_that_is_seconds_behind", what_is_not_there_is_drawn_again_once_on_a_page_that_is_seconds_behind_now);
    }

    async fn what_is_not_there_is_drawn_again_once_on_a_page_that_is_seconds_behind_now() {
        is_drawn_again(0, 250).await;
    }

    async fn is_drawn_again(late: u64, each: u64) {
        use Fate::{Fine, Lost, Odd, Refused};
        let paper = || {
            paints(Instant::now() + Duration::from_secs(60));
            crate::capture::PICTURE.with_borrow(|shows| shows.as_ref().unwrap().base64.clone())
        };
        drawn("scene-clean", &[&[PLACE, THINGS, END]], &[]).await;
        let (clean, shapes) = (paper(), THERE.with_borrow(Vec::len));
        LATE.set(Duration::from_millis(late));
        EACH.set(Duration::from_millis(each));
        for (name, fate, begins) in [
            // The ground, before anything stands on it. An undo would take the sky, for that is the last one there.
            ("ground", &[Fine, Lost][..], &["polygon", "polygon", "polygon", "polygon", "line"][..]),
            // It came, but not as it should be.
            ("ground-odd", &[Fine, Odd], &["polygon", "polygon", "undo", "polygon", "polygon", "line"]),
            // The sky. The ground that touches it is taken back for it, and not drawn over itself.
            ("sky", &[Lost], &["polygon", "polygon", "undo", "polygon", "polygon", "polygon", "line"]),
            ("both", &[Lost, Lost], &["polygon", "polygon", "polygon", "polygon", "polygon", "line"]),
            // One of the things, which nothing else touches: no other is taken back for it.
            ("thing", &[Fine, Fine, Lost], &["polygon", "polygon", "polygon", "line", "arrow", "text", "text", "polygon", "left"]),
            // The last one, of which the first picture says nothing yet when the page is late.
            ("last", &[Fine, Fine, Fine, Fine, Fine, Fine, Lost], &["polygon", "polygon", "polygon", "line", "arrow", "text", "text", "text", "left"]),
            // One that did not go out is tried again in its turn.
            ("refused", &[Fine, Fine, Refused], &["polygon", "polygon", "no polygon", "polygon", "line"]),
        ] {
            let name = format!("{name}-{late}-{each}");
            let (ok, says, drew, asked) = drawn(&format!("scene-{name}"), &[&[PLACE, THINGS, END]], fate).await;
            assert!(ok && asked.len() == 1, "{name}: {says}");
            assert_eq!(drew[..begins.len()], *begins, "{name}: {drew:?}");
            assert_eq!(THERE.with_borrow(Vec::len), shapes, "{name}");
            assert!(paper() == clean, "{name}: all of it is there, and nothing else");
        }
    }

    /// Excalidraw takes a polygon back corner by corner, and the rest of it would stay open on the board.
    #[test]
    fn a_polygon_by_corners_and_what_lies_under_one_are_told_and_not_taken_back() {
        crate::daemon::tests::stack::stays_within("cena::a_polygon_by_corners_and_what_lies_under_one_are_told_and_not_taken_back", a_polygon_by_corners_and_what_lies_under_one_are_told_and_not_taken_back_now);
    }

    async fn a_polygon_by_corners_and_what_lies_under_one_are_told_and_not_taken_back_now() {
        use Fate::{Fine, Lost, Odd};
        CORNERS.set(true);
        for (name, fate, begins) in [
            // It is there, and not as it should be.
            ("odd", &[Fine, Odd][..], &["polygon", "polygon", "polygon", "line"][..]),
            // The ground covers it.
            ("under", &[Lost], &["polygon", "polygon", "polygon", "line"]),
        ] {
            let (ok, says, drew, _) = drawn(&format!("corners-{name}"), &[&[PLACE, THINGS, END]], fate).await;
            assert!(!ok && says.contains("faltou"), "{name}: {says}");
            assert!(drew.starts_with(&begins.iter().map(|word| word.to_string()).collect::<Vec<_>>()) && !drew.contains(&"undo".to_string()), "{name}: {drew:?}");
        }
        // What lies on no polygon and under none is taken back still, and one that nothing covers is drawn again.
        let (ok, says, drew, _) = drawn("corners-last", &[&[PLACE, END]], &[Fine, Lost]).await;
        assert!(ok, "{says}");
        assert_eq!(drew, ["polygon", "polygon", "polygon", "left"]);
    }

    /// Others cover them, so no picture shows them. A few of these are in every drawing.
    #[test]
    fn a_drawing_of_which_most_was_not_seen_is_never_called_done() {
        crate::daemon::tests::stack::stays_within("cena::a_drawing_of_which_most_was_not_seen_is_never_called_done", a_drawing_of_which_most_was_not_seen_is_never_called_done_now);
    }

    async fn a_drawing_of_which_most_was_not_seen_is_never_called_done_now() {
        let of = |more: usize, color: &str| format!("free {color} {0} {0} {1} {0} {1} {1} {0} {1}\n", 300 - more, 500 + more);
        let (small, middle, large) = (of(0, "red4"), of(20, "green3"), of(40, "blue3"));
        let (ok, says, drew, asked) = drawn("hidden-most", &[&["scene ilustracao\n", &small, &middle, &large, END]], &[]).await;
        assert!(!ok && says.contains("não consegui conferir tudo") && asked.len() == 1, "{says}");
        assert_eq!(drew.len(), 4, "{drew:?}");
        let (ok, says, ..) = drawn("hidden-one", &[&["scene ilustracao\n", &small, &large, END]], &[]).await;
        assert!(ok, "{says}");
    }

    fn many() -> String {
        (0..20).map(|i| format!("free red4 {0} {1} {2} {1} {2} {3} {0} {3}\n", 20 + i % 5 * 190, 60 + i / 5 * 160, 140 + i % 5 * 190, 160 + i / 5 * 160)).collect()
    }

    /// 20 polygons went out in 1.6 s, the page was at them for seconds, and 19 came twice (24/12/2026).
    #[test]
    fn of_many_shapes_that_the_page_paints_seconds_later_none_is_drawn_twice() {
        crate::daemon::tests::stack::stays_within("cena::of_many_shapes_that_the_page_paints_seconds_later_none_is_drawn_twice", of_many_shapes_that_the_page_paints_seconds_later_none_is_drawn_twice_now);
    }

    async fn of_many_shapes_that_the_page_paints_seconds_later_none_is_drawn_twice_now() {
        EACH.set(Duration::from_millis(200));
        let (ok, says, drew, asked) = drawn("behind", &[&["scene ilustracao\n", &many(), END]], &[]).await;
        assert!(ok && says == "Desenhei o lugar." && asked.len() == 1, "{says}");
        assert_eq!(drew.len(), 21, "{drew:?}");
        assert!(BEHIND.get() > Duration::from_secs(2), "the page was not behind: {:?}", BEHIND.get());
    }

    /// Nobody knows what is there, and the user reads that it is not over.
    #[test]
    fn on_a_page_that_never_tells_that_it_took_all_the_drawing_stops() {
        crate::daemon::tests::stack::stays_within("cena::on_a_page_that_never_tells_that_it_took_all_the_drawing_stops", on_a_page_that_never_tells_that_it_took_all_the_drawing_stops_now);
    }

    async fn on_a_page_that_never_tells_that_it_took_all_the_drawing_stops_now() {
        EACH.set(Duration::from_secs(20));
        STUCK.set(true);
        // In the middle, after the background, and at the end.
        for (name, things, begins) in [("stuck", THINGS, &["polygon", "polygon", "left"][..]), ("stuck-end", "", &["polygon", "polygon", "left"])] {
            let (ok, says, drew, asked) = drawn(name, &[&[PLACE, things, END]], &[]).await;
            assert!(!ok && says.starts_with("Parei no meio do desenho") && says.contains(SILENT) && asked.len() == 1, "{says}");
            assert_eq!(drew, begins, "nothing again, nothing taken back and nothing more");
        }
    }

    /// The sign came before the page was at the end, which was never seen: the last ones are told as missing, and none comes twice.
    #[test]
    fn a_sign_that_comes_too_early_draws_nothing_twice() {
        crate::daemon::tests::stack::stays_within("cena::a_sign_that_comes_too_early_draws_nothing_twice", a_sign_that_comes_too_early_draws_nothing_twice_now);
    }

    async fn a_sign_that_comes_too_early_draws_nothing_twice_now() {
        EACH.set(Duration::from_millis(200));
        HASTY.set(true);
        let (ok, says, drew, asked) = drawn("hasty", &[&["scene ilustracao\n", &many(), END]], &[]).await;
        assert!(!ok && says.contains("faltou uma figura") && asked.len() == 1, "{says}");
        assert_eq!(drew.len(), 21, "{drew:?}");
        assert!(BEHIND.get() > Duration::from_secs(2), "the page was not behind: {:?}", BEHIND.get());
    }

    /// It said that it took all, and the last ones are not there: that is a page that has not painted yet sooner than a loss.
    #[test]
    fn when_all_the_last_ones_are_missing_they_are_told_and_not_drawn_again() {
        crate::daemon::tests::stack::stays_within("cena::when_all_the_last_ones_are_missing_they_are_told_and_not_drawn_again", when_all_the_last_ones_are_missing_they_are_told_and_not_drawn_again_now);
    }

    async fn when_all_the_last_ones_are_missing_they_are_told_and_not_drawn_again_now() {
        use Fate::{Fine, Half, Lost};
        for (name, last) in [("tail", [Lost, Lost, Lost]), ("tail-doubt", [Lost, Half, Lost])] {
            let of = |at: usize| format!("free red4 {0} 200 {1} 200 {1} 300 {0} 300\n", at * 150, at * 150 + 100);
            let scene: String = (0..6).map(of).collect();
            let fate = [&[Fine; 3][..], &last].concat();
            let (ok, says, drew, _) = drawn(name, &[&["scene ilustracao\n", &scene, END]], &fate).await;
            assert!(!ok && says.contains("faltou"), "{name}: {says}");
            assert_eq!(drew.len(), 7, "{name}: {drew:?}");
        }
    }

    /// Half of it is there, and no picture tells what became of it.
    #[test]
    fn what_the_last_picture_leaves_in_doubt_is_never_called_done() {
        crate::daemon::tests::stack::stays_within("cena::what_the_last_picture_leaves_in_doubt_is_never_called_done", what_the_last_picture_leaves_in_doubt_is_never_called_done_now);
    }

    async fn what_the_last_picture_leaves_in_doubt_is_never_called_done_now() {
        use Fate::{Fine, Half};
        let (ok, says, drew, asked) = drawn("doubt", &[&[PLACE, THINGS, END]], &[Fine, Fine, Half]).await;
        assert!(!ok && says.contains("não consegui conferir tudo") && asked.len() == 1, "{says}");
        assert_eq!(drew.len(), 8, "{drew:?}");
    }

    /// Nothing is missing, and one picture tells it: after the background, and at the end.
    #[test]
    fn a_page_that_paints_soon_costs_no_second_picture() {
        crate::daemon::tests::stack::stays_within("cena::a_page_that_paints_soon_costs_no_second_picture", a_page_that_paints_soon_costs_no_second_picture_now);
    }

    async fn a_page_that_paints_soon_costs_no_second_picture_now() {
        LATE.set(Duration::from_millis(20));
        let (ok, says, ..) = drawn("soon", &[&[PLACE, THINGS, END]], &[]).await;
        assert!(ok, "{says}");
        assert_eq!(LOOKS.get(), 2);
    }

    async fn comes_late(name: &str, things: &str, all: &[&str]) {
        LATE.set(Duration::from_millis(100));
        let (ok, says, drew, asked) = drawn(name, &[&[PLACE, things, END]], &[]).await;
        assert!(ok && asked.len() == 1, "{says}");
        assert_eq!(drew, all);
    }

    /// In the t5 a picture that began 2 ms after the last shape was without it (24/12/2026).
    #[test]
    fn a_last_shape_that_the_page_paints_late_is_not_drawn_twice() {
        crate::daemon::tests::stack::stays_within("cena::a_last_shape_that_the_page_paints_late_is_not_drawn_twice", a_last_shape_that_the_page_paints_late_is_not_drawn_twice_now);
    }

    async fn a_last_shape_that_the_page_paints_late_is_not_drawn_twice_now() {
        comes_late("late-last", "", &["polygon", "polygon", "left"]).await;
    }

    #[test]
    fn of_a_background_that_the_page_paints_late_nothing_is_taken_back() {
        crate::daemon::tests::stack::stays_within("cena::of_a_background_that_the_page_paints_late_nothing_is_taken_back", of_a_background_that_the_page_paints_late_nothing_is_taken_back_now);
    }

    async fn of_a_background_that_the_page_paints_late_nothing_is_taken_back_now() {
        comes_late("late-ground", THINGS, &["polygon", "polygon", "polygon", "line", "arrow", "text", "text", "left"]).await;
    }

    #[test]
    fn a_background_that_is_missing_at_the_end_is_told_and_covers_nothing() {
        crate::daemon::tests::stack::stays_within("cena::a_background_that_is_missing_at_the_end_is_told_and_covers_nothing", a_background_that_is_missing_at_the_end_is_told_and_covers_nothing_now);
    }

    async fn a_background_that_is_missing_at_the_end_is_told_and_covers_nothing_now() {
        use Fate::{Fine, Lost};
        let (ok, says, drew, asked) = drawn("scene-no-sky", &[&[PLACE, THINGS, END]], &[Lost, Fine, Lost, Fine, Lost, Fine]).await;
        assert!(!ok && says.contains("faltou uma figura") && asked.len() == 1, "{says}");
        assert_eq!(drew[8..], ["polygon", "line", "arrow", "text", "text", "left"], "{drew:?}");
    }

    /// Whichever shape is lost or comes out odd, and also when the model writes all of the scene again instead of what is missing.
    #[test]
    fn no_shape_is_on_the_board_twice() {
        crate::daemon::tests::stack::stays_within("cena::no_shape_is_on_the_board_twice", no_shape_is_on_the_board_twice_now);
    }

    async fn no_shape_is_on_the_board_twice_now() {
        let scene = "scene ilustracao\nfree blue2 0 0 1000 0 1000 500 0 500\nfree green3 0 500 1000 500 1000 750 0 750\nfig casa 350 250 300 350 red4 brown4\nfig sol 750 40 150 150 yellow3\nlabel 500 680 \"casa\"\nend\ndone \"Pronto.\"\n";
        let (ok, says, clean, _) = drawn("twice-clean", &[&[scene]], &[]).await;
        assert!(ok, "{says}");
        let shapes = clean.len() - 1;
        for lost in 0..shapes {
            for bad in [Fate::Lost, Fate::Odd] {
                let mut fate = vec![Fate::Fine; lost];
                fate.push(bad);
                // `drawn` looks for shapes that are there twice.
                let (ok, says, _, asked) = drawn(&format!("twice-{lost}-{bad:?}"), &[&[scene], &[scene]], &fate).await;
                let there = THERE.with_borrow(Vec::len);
                assert!(there <= shapes && (!ok || there == shapes || bad == Fate::Odd), "{lost} {bad:?}: {there} of {shapes}, asked {} times: {says}", asked.len());
            }
        }
    }

    #[test]
    fn what_the_hands_cannot_repair_goes_to_the_model_once() {
        crate::daemon::tests::stack::stays_within("cena::what_the_hands_cannot_repair_goes_to_the_model_once", what_the_hands_cannot_repair_goes_to_the_model_once_now);
    }

    async fn what_the_hands_cannot_repair_goes_to_the_model_once_now() {
        let odd = "fig xyzzy 700 100 100 100 red\nwobble 3 4\n";
        let (ok, says, drew, asked) = drawn("scene-asks", &[&[PLACE, odd, THINGS, END], &["scene ilustracao\nfree red4 700 100 800 100 750 200\nline black 850 300 900 350\nend\ndone \"Agora sim.\"\n"]], &[]).await;
        assert_eq!((ok, says.as_str()), (true, "Agora sim."));
        assert!(drew.len() == 10 && drew.iter().position(|what| what == "left") == Some(9), "the app is left as it was after all of it: {drew:?}");
        assert!(asked.len() == 2 && asked[1].contains("fig xyzzy 700 100 100 100 red") && asked[1].contains("wobble 3 4") && !asked[1].contains("free green3"), "asked {} times", asked.len());
        // and what is still missing the user reads, also when the model says that all is well
        let (ok, says, _, asked) = drawn("scene-asks-once", &[&[PLACE, odd, THINGS, END], &["scene ilustracao\nfig xyzzy 700 100 100 100 red\nend\ndone \"Pronto.\"\n"]], &[]).await;
        assert!(!ok && says.contains("faltou xyzzy") && asked.len() == 2, "{says}");
    }

    #[test]
    fn what_the_model_leaves_out_when_it_is_asked_is_still_missing() {
        crate::daemon::tests::stack::stays_within("cena::what_the_model_leaves_out_when_it_is_asked_is_still_missing", what_the_model_leaves_out_when_it_is_asked_is_still_missing_now);
    }

    async fn what_the_model_leaves_out_when_it_is_asked_is_still_missing_now() {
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

    /// An answer is for the question that asked for it. Its end may come late, twice or never, and with more words before it: nothing goes out by
    /// what is left of another one, and nothing goes out twice.
    #[tokio::test]
    async fn no_act_comes_of_the_answer_to_another_question() {
        use crate::direct::tests::Does::{self, Begins, Ends, Hangs, Says, Stops, Waits};
        const DRAWS: Does = Says("scene ilustracao\nfree red4 100 200 200 200 200 300 100 300\nline brown5 500 550 700 600\narrow 300 450 600 450 \"vai\"\ntitle \"Um lugar\"\n");
        const ODD: Does = Says("fig xyzzy 700 100 100 100 red\n");
        // What came with the drawing did not run, and the model is asked for it.
        const MORE: Does = Says("end\npress a\ndone \"x\"\n");
        const DONE: Does = Says("end\ndone \"Desenhei.\"\n");
        const AGAIN: &[Does] = &[Says("scene ilustracao\nfree red4 700 100 800 100 750 200\nend\ndone \"Agora sim.\"\n"), Ends];
        const OTHER: Does = Says("press z\n");
        const SENDS: Does = Says("type \"oi\"\npress enter\n");
        const B: &[Does] = &[Says("press b\n"), Ends];
        const C: &[Does] = &[Says("press c\n"), Ends];
        const FIM: &[Does] = &[Says("done \"Fim.\"\n"), Ends];
        type Case = (&'static str, &'static [&'static [Does]], &'static [&'static str], bool, &'static str);
        let cases: &[Case] = &[
            ("drawn", &[&[DRAWS, MORE, Ends], B, FIM], &["b"], true, "Fim."),
            ("drawn-late", &[&[DRAWS, MORE, Waits(300), Ends], B, FIM], &["b"], true, "Fim."),
            ("drawn-late-words", &[&[DRAWS, MORE, Waits(300), OTHER, Ends], B, FIM], &["b"], true, "Fim."),
            ("drawn-never", &[&[DRAWS, MORE, Hangs], B, FIM], &[], false, crate::direto::REST_LEFT),
            ("drawn-twice", &[&[DRAWS, MORE, Ends, Ends], B, FIM], &[], false, "fora de ordem"),
            ("missing-late", &[&[DRAWS, ODD, DONE, Waits(300), Ends], AGAIN], &[], true, "Agora sim."),
            ("missing-never", &[&[DRAWS, ODD, DONE, Hangs], AGAIN], &[], false, "faltou xyzzy"),
            ("late", &[&[Says("press b\n"), Waits(300), Ends], C, FIM], &["b", "c"], true, "Fim."),
            ("twice", &[&[Says("press b\n"), Ends, Ends], C, FIM], &["b"], false, "fora de ordem"),
            // The next question is out by then.
            ("twice-later", &[&[Says("press b\n"), Ends, Waits(700), Ends], C, FIM], &["b"], false, "fora de ordem"),
            ("twice-in-the-middle", &[B, &[Begins, Says("press c\n"), Ends, OTHER, Stops, Ends], FIM], &["b", "c"], false, "fora de ordem"),
            ("sent-never", &[&[SENDS, Hangs], C, FIM], &["Return"], false, "Parte do pedido pode já ter sido feita"),
            ("sent-twice", &[&[SENDS, Ends, Ends], &[SENDS, Ends], FIM], &["Return"], false, "Parte do pedido pode já ter sido feita"),
        ];
        for (name, answers, keys, goes, says) in cases {
            let name = format!("answers-{name}");
            let (cli, mind) = crate::direct::tests::does(&name, answers);
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "desenha", mind).await;
            FAKE.set(Some(Fake::new(&[])));
            THERE.take();
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().count();
            let went: Vec<String> = crate::direct::tests::sent(&seen).iter().filter_map(|op| op["keys"][0].as_str().map(String::from)).collect();
            assert!((went.iter().map(String::as_str).eq(keys.iter().copied()), ok) == (true, *goes) && summary.contains(says), "{name}: {went:?} {ok} {summary}, asked {asked} times");
        }
    }

    #[test]
    fn half_a_drawing_is_never_called_done() {
        crate::daemon::tests::stack::stays_within("cena::half_a_drawing_is_never_called_done", half_a_drawing_is_never_called_done_now);
    }

    async fn half_a_drawing_is_never_called_done_now() {
        let (ok, says, _, _) = drawn("scene-half", &[&[PLACE, THINGS, "done \"Pronto.\"\n"]], &[]).await;
        assert!(!ok && says.contains("pela metade"), "{says}");
        // hands that do nothing here stop at the fourth
        let (ok, says, drew, asked) = drawn("scene-no-hands", &[&[PLACE, THINGS, END]], &[Fate::Refused; 40]).await;
        assert!(!ok && says.contains("Parei no meio do desenho") && asked.len() == 1, "{says}");
        assert!(drew.len() == 2 * GIVES_UP + 1 && drew.last().unwrap() == "left", "{drew:?}");
    }

    #[test]
    fn an_answer_without_what_it_was_asked_for_is_no_success() {
        crate::daemon::tests::stack::stays_within("cena::an_answer_without_what_it_was_asked_for_is_no_success", an_answer_without_what_it_was_asked_for_is_no_success_now);
    }

    async fn an_answer_without_what_it_was_asked_for_is_no_success_now() {
        let odd = "fig xyzzy 700 100 100 100 red\n";
        for (name, then) in [("scene-owes", "done \"Pronto.\"\n"), ("scene-owes-says", "say \"Pronto.\"\n")] {
            let (ok, says, drew, asked) = drawn(name, &[&[PLACE, odd, THINGS, END], &[then]], &[]).await;
            assert!(!ok && says.contains("faltou xyzzy") && asked.len() == 2, "{name}: {says}");
            assert_eq!(drew.iter().filter(|what| *what == "left").count(), 1, "{name}");
        }
    }

    #[test]
    fn where_the_app_does_not_get_ready_the_model_hears_so_and_goes_on_by_hand() {
        crate::daemon::tests::stack::stays_within("cena::where_the_app_does_not_get_ready_the_model_hears_so_and_goes_on_by_hand", where_the_app_does_not_get_ready_the_model_hears_so_and_goes_on_by_hand_now);
    }

    async fn where_the_app_does_not_get_ready_the_model_hears_so_and_goes_on_by_hand_now() {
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

    #[test]
    fn a_detail_that_is_too_small_is_left_out_and_a_thing_that_is_goes_missing() {
        crate::daemon::tests::stack::stays_within("cena::a_detail_that_is_too_small_is_left_out_and_a_thing_that_is_goes_missing", a_detail_that_is_too_small_is_left_out_and_a_thing_that_is_goes_missing_now);
    }

    async fn a_detail_that_is_too_small_is_left_out_and_a_thing_that_is_goes_missing_now() {
        let dot = Shape::Ellipse { at: Rect { x: 10.0, y: 10.0, w: 4.0, h: 4.0 }, paint: Paint::plain(INK) };
        let large = Shape::Ellipse { at: Rect { x: 10.0, y: 10.0, w: 90.0, h: 90.0 }, paint: Paint::plain(INK) };
        let mut cena = empty_board();
        assert_eq!(cena.fitting(vec![large.clone(), dot.clone()], "sol", true), Some(vec![large.clone()]));
        assert_eq!(cena.skipped, [("sol".to_string(), 1)]);
        assert_eq!(cena.fitting(vec![dot.clone()], "sol", true), None);
        assert_eq!(cena.fitting(vec![large, dot], "uma caixa", false), None);
    }

    #[test]
    fn a_scene_is_only_for_a_board_that_is_empty() {
        crate::daemon::tests::stack::stays_within("cena::a_scene_is_only_for_a_board_that_is_empty", a_scene_is_only_for_a_board_that_is_empty_now);
    }

    async fn a_scene_is_only_for_a_board_that_is_empty_now() {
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
            assert!(!ok && asked.contains("This app takes a scene") == takes, "{name}: nothing was drawn");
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

    /// The pill lies on the board there. Also when the request does not say that it is for a drawing, and only the model takes it for one.
    #[test]
    fn in_a_browser_that_fills_the_screen_nothing_is_drawn_and_the_user_reads_why() {
        crate::daemon::tests::stack::stays_within("cena::in_a_browser_that_fills_the_screen_nothing_is_drawn_and_the_user_reads_why", in_a_browser_that_fills_the_screen_nothing_is_drawn_and_the_user_reads_why_now);
    }

    async fn in_a_browser_that_fills_the_screen_nothing_is_drawn_and_the_user_reads_why_now() {
        for (name, request, asked) in [("full-asked", "desenha", 0), ("full-scene", "mostra como é um lugar", 1)] {
            let (cli, mind) = crate::direct::tests::writes(name, &[&[PLACE, THINGS, END]], false);
            let (shared, seen, task) = crate::direct::tests::turn_of(name, request, mind).await;
            shared.lock().await.wm_state.windows[0].fullscreen = true;
            DREW.take();
            FAKE.set(Some(Fake::new(&[])));
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            assert!(!ok && summary == "Não consigo desenhar com o navegador em tela cheia. Saia dela e peça de novo.", "{name}: {summary}");
            assert!(DREW.take().is_empty() && crate::daemon::tests::inputs(&seen) == 0, "{name}");
            assert_eq!(std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap_or_default().lines().count(), asked, "{name}");
        }
    }

    /// The model hears why, for it may draw with the pointer next to it. When it does nothing at all, the user hears it.
    #[test]
    fn on_a_board_that_has_something_the_model_and_the_user_hear_so() {
        crate::daemon::tests::stack::stays_within("cena::on_a_board_that_has_something_the_model_and_the_user_hear_so", on_a_board_that_has_something_the_model_and_the_user_hear_so_now);
    }

    async fn on_a_board_that_has_something_the_model_and_the_user_hear_so_now() {
        let done: &[&str] = &["done \"Desenhei.\"\n"];
        const SCENE: &[&str] = &[PLACE, THINGS, END];
        let stroke = Shape::Line { points: vec![(960.0, 700.0), (985.0, 720.0)], color: INK, smooth: false };
        // Of one at the top nobody knows before the app is ready: it may be the help of the app.
        let on_top = Shape::Text { at: (500.0, 25.0), text: "algo no alto".into(), color: INK, size: Size::Name };
        let nothing = (false, "Não desenhei: o quadro parece já ter algo, um desenho ou a grade, e não consegui desenhar ao lado. Abra um quadro vazio, sem grade, e peça de novo.");
        for (name, on, replies, says, tells) in [
            ("taken-does-nothing", &stroke, vec![SCENE, done, done], nothing, 1),
            ("taken-by-hand", &stroke, vec![SCENE, &["press a\n"], done], (true, "Desenhei."), 1),
            ("taken-on-top", &on_top, vec![SCENE, SCENE, done, done], nothing, 2),
        ] {
            let (cli, mind) = crate::direct::tests::writes(name, &replies, false);
            let (shared, _seen, task) = crate::direct::tests::turn_of(name, "desenha", mind).await;
            DREW.take();
            let fake = Fake::new(&[]).with(std::slice::from_ref(on));
            fake.shows();
            FAKE.set(Some(fake));
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            assert_eq!((ok, summary.as_str()), says, "{name}");
            assert!(DREW.take().iter().all(|what| what == "left"), "{name}");
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            let told = asked.lines().nth(tells).unwrap();
            assert!(told.contains("something is on it already") && told.contains("in the empty space next to it"), "{name}: {asked}");
        }
        // Without a picture nobody knows what is there, and nobody is told that something is.
        let (cli, mind) = crate::direct::tests::writes("taken-unseen", &[SCENE, done, done], false);
        let (shared, _seen, task) = crate::direct::tests::turn_of("taken-unseen", "desenha", mind).await;
        BLIND.set(true);
        FAKE.set(Some(Fake::new(&[])));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        BLIND.set(false);
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        assert!(!ok && !summary.contains("já ter algo") && !asked.contains("something is on"), "{summary}: {asked}");
    }

    /// What the user has out of sight would come under the scene.
    #[test]
    fn nothing_moves_the_view_while_a_scene_is_drawn_and_the_rest_of_the_task_comes_after_it() {
        crate::daemon::tests::stack::stays_within("cena::nothing_moves_the_view_while_a_scene_is_drawn_and_the_rest_of_the_task_comes_after_it", nothing_moves_the_view_while_a_scene_is_drawn_and_the_rest_of_the_task_comes_after_it_now);
    }

    async fn nothing_moves_the_view_while_a_scene_is_drawn_and_the_rest_of_the_task_comes_after_it_now() {
        let moves = "scroll 100 100 0 300\npress ctrl+0\ndrag 10 10 200 200\nclick 50 50\n";
        let (cli, mind) = crate::direct::tests::writes("scene-moves", &[&[PLACE, moves, THINGS, END], &["press ctrl+s\n"], &["done \"Desenhado e salvo.\"\n"]], false);
        let (shared, seen, task) = crate::direct::tests::turn_of("scene-moves", "desenha e salva", mind).await;
        DREW.take();
        FAKE.set(Some(Fake::new(&[])));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        // Nothing shows whether it was saved.
        assert!(ok && summary == "Apertei Ctrl+S, mas isso não aparece na tela, e não consegui conferir.", "{summary}");
        let sent: Vec<_> = seen.lock().unwrap().iter().flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).collect();
        assert!(sent.len() == 1 && sent[0]["type"] == "key_combo", "only what came after it: {sent:?}");
        assert_eq!(DREW.take().len(), 8);
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        let second = asked.lines().nth(1).unwrap();
        assert!(second.contains("your scene is drawn") && second.contains("4 command(s)"), "{second}");
    }

    #[test]
    fn a_scene_that_comes_again_once_it_is_drawn_is_left_out_and_is_no_failure() {
        crate::daemon::tests::stack::stays_within("cena::a_scene_that_comes_again_once_it_is_drawn_is_left_out_and_is_no_failure", a_scene_that_comes_again_once_it_is_drawn_is_left_out_and_is_no_failure_now);
    }

    async fn a_scene_that_comes_again_once_it_is_drawn_is_left_out_and_is_no_failure_now() {
        let (_cli, mind) = crate::direct::tests::writes("scene-again", &[&[PLACE, "press ctrl+s\n", THINGS, END], &[PLACE, THINGS, END]], false);
        let (shared, _seen, task) = crate::direct::tests::turn_of("scene-again", "desenha e salva", mind).await;
        DREW.take();
        FAKE.set(Some(Fake::new(&[])));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        assert!(ok && summary == "Desenhei o lugar.", "{summary}");
        assert_eq!(DREW.take().len(), 8, "once");
    }

    #[test]
    fn another_scene_after_the_first_is_told_to_be_for_the_pointer() {
        crate::daemon::tests::stack::stays_within("cena::another_scene_after_the_first_is_told_to_be_for_the_pointer", another_scene_after_the_first_is_told_to_be_for_the_pointer_now);
    }

    async fn another_scene_after_the_first_is_told_to_be_for_the_pointer_now() {
        let other = "scene ilustracao\nfree red4 700 100 800 100 750 200\nend\ndone \"Desenhei os dois.\"\n";
        for (name, replies, fine) in [
            ("scene-other", vec![&[PLACE, "press ctrl+s\n", THINGS, END][..], &[other], &["press a\n"], &["done \"Os dois.\"\n"]], true),
            ("scene-other-insists", vec![&[PLACE, "press ctrl+s\n", THINGS, END][..], &[other], &["done \"Os dois.\"\n"], &["done \"Os dois.\"\n"]], false),
        ] {
            let (cli, mind) = crate::direct::tests::writes(name, &replies, false);
            let (shared, _seen, task) = crate::direct::tests::turn_of(name, "desenha dois", mind).await;
            DREW.take();
            FAKE.set(Some(Fake::new(&[])));
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            assert!(ok == fine && (summary == "Os dois.") == fine, "{name}: {summary}");
            assert_eq!(DREW.take().len(), 8, "{name}: the first one alone");
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            assert!(asked.lines().nth(2).unwrap().contains("takes no scene now"), "{name}");
        }
    }

    /// An act before it changes nothing in that: the hands never got ready, and nothing was drawn.
    #[test]
    fn a_scene_that_never_began_is_not_called_done() {
        crate::daemon::tests::stack::stays_within("cena::a_scene_that_never_began_is_not_called_done", a_scene_that_never_began_is_not_called_done_now);
    }

    async fn a_scene_that_never_began_is_not_called_done_now() {
        let done: &[&str] = &["done \"Desenhei.\"\n"];
        for (name, first) in [("scene-never", ""), ("scene-never-acts", "press v\n")] {
            let (_cli, mind) = crate::direct::tests::writes(name, &[&[first, PLACE, THINGS, END], done, done], false);
            let (shared, _seen, task) = crate::direct::tests::turn_of(name, "desenha", mind).await;
            FAKE.set(Some(Fake::new(&[Fate::Unready])));
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            assert!(!ok && summary == "Não terminei: o último passo não saiu.", "{name}: {summary}");
        }
    }

    /// Only a drawing that is there as a whole goes on to the rest of the task: of one with something missing the user reads that.
    #[test]
    fn a_scene_that_came_out_in_part_is_not_called_done_by_the_same_scene_again() {
        crate::daemon::tests::stack::stays_within("cena::a_scene_that_came_out_in_part_is_not_called_done_by_the_same_scene_again", a_scene_that_came_out_in_part_is_not_called_done_by_the_same_scene_again_now);
    }

    async fn a_scene_that_came_out_in_part_is_not_called_done_by_the_same_scene_again_now() {
        use Fate::{Fine, Lost};
        let fate = [Lost, Fine, Lost, Fine, Lost, Fine];
        let (ok, says, _, asked) = drawn("scene-part-again", &[&[PLACE, "press ctrl+s\n", THINGS, END], &[PLACE, THINGS, END]], &fate).await;
        assert!(!ok && says.contains("faltou uma figura") && asked.len() == 1, "{says}");
    }

    /// Only when the app says so: the second Esc of the user may have closed it.
    #[test]
    fn after_a_stop_the_user_reads_of_a_line_that_is_open_still_and_only_then() {
        crate::daemon::tests::stack::stays_within("cena::after_a_stop_the_user_reads_of_a_line_that_is_open_still_and_only_then", after_a_stop_the_user_reads_of_a_line_that_is_open_still_and_only_then_now);
    }

    async fn after_a_stop_the_user_reads_of_a_line_that_is_open_still_and_only_then_now() {
        use lume_dive_core::protocol::DaemonEvent;
        let waits = "Library\nClick on last point or press or to finish\nHelp";
        for (name, left, words, other, tells) in [
            ("line-open", true, waits, false, true),
            ("line-closed", true, "Library\nClick to start multiple points, drag for single line", false, false),
            ("line-none", false, waits, false, false),
            ("line-elsewhere", true, waits, true, false),
        ] {
            let (_cli, mind) = crate::direct::tests::writes(name, &[&[PLACE]], true);
            let (shared, seen, task) = crate::direct::tests::turn_of(name, "desenha", mind).await;
            DREW.take();
            FAKE.set(Some(Fake::new(&[])));
            let mut events = shared.lock().await.events_tx.subscribe();
            for _ in 0..200 {
                if DREW.with_borrow(Vec::len) == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            if left {
                crate::lapis::tests::left_open(&shared, if other { "another" } else { "1" }).await;
            }
            crate::lapis::tests::PAGE_SAYS.set(Some(words.into()));
            shared.lock().await.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, None);
            tokio::time::timeout(Duration::from_secs(5), task).await.expect("a stop ends it").unwrap();
            let read: Vec<String> = std::iter::from_fn(|| events.try_recv().ok()).filter_map(|event| if let DaemonEvent::Aborted { reason } = event { Some(reason) } else { None }).collect();
            assert_eq!(read, if tells { vec!["Parei. Ficou uma linha aberta no desenho: aperte Esc para fechar."] } else { vec![] }, "{name}");
            assert_eq!(crate::daemon::tests::inputs(&seen), 0, "{name}: nothing goes out after a stop");
        }
    }

    #[test]
    fn a_stop_ends_a_drawing_at_once() {
        crate::daemon::tests::stack::stays_within("cena::a_stop_ends_a_drawing_at_once", a_stop_ends_a_drawing_at_once_now);
    }

    async fn a_stop_ends_a_drawing_at_once_now() {
        let (_cli, mind) = crate::direct::tests::writes("scene-stop", &[&[PLACE]], true);
        let (shared, _seen, task) = crate::direct::tests::turn_of("scene-stop", "desenha", mind).await;
        DREW.take();
        FAKE.set(Some(Fake::new(&[])));
        for _ in 0..200 {
            if DREW.with_borrow(Vec::len) == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(DREW.with_borrow(Vec::len), 2, "drawn while the model still writes");
        shared.lock().await.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, None);
        tokio::time::timeout(std::time::Duration::from_secs(5), task).await.expect("a stop ends it").unwrap();
        assert_eq!(DREW.with_borrow(Vec::len), 2);
    }
}
