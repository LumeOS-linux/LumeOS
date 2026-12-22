// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the time of a typed request goes, from Enter to its end.
//!
//! Each request leaves one `turn.times` event with numbers and nothing else: no word of the user, the
//! screen or the model. `lume-dived --times` sums them up in a table that can be shown to anyone.
//!
//! Every moment goes to one part only, so the parts never add up to more than the whole. While the Dive
//! waits for an answer of the user the clock stands still ([`Part::Asked`]). Otherwise the first of these
//! that is under way gets it: hands, picture, tree, model. A model with tools is thus not charged for
//! what the Dive does for it, even when it asks for two things at once. `null` means nobody knows.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lume_dive_core::config::DiveEngine;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::daemon::{SharedState, own_task};

/// What the time goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The picture of the screen, with the list of windows read for it.
    Picture,
    /// The buttons and fields of the window in front.
    Tree,
    /// A model at work, while the Dive does nothing for it.
    Model,
    /// Carrying out a plan: aiming, sending, checking, waiting for the screen to react.
    Hands,
    /// Waiting for the screen to react. Part of [`Part::Hands`].
    Settle,
    /// A second model finding a target by its looks. Part of [`Part::Hands`].
    Aim,
    /// Waiting for the user to answer a question. Whoever asks one measures it.
    #[allow(dead_code)]
    Asked,
}

const PARTS: usize = Part::Asked as usize + 1;

/// How a request is carried out, by its number in the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Path {
    Shortcut = 0,
    Fast = 1,
    Deep = 2,
}

/// How a request ended, by its number in the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Done = 0,
    NotDone = 1,
    /// Another one came before it ended.
    Replaced = 2,
}

/// What a model took. Only what it told is counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Spent {
    /// Answers of the model that began to arrive. With tools, one question takes several.
    pub(crate) trips: u32,
    /// What it wrote, `None` when it never said.
    pub(crate) tokens_out: Option<u64>,
    /// Questions sent whose whole cost was not told: `tokens_out` leaves something out.
    pub(crate) untold: u32,
    /// The answer that is arriving, and what it wrote so far.
    answer: (String, u64),
}

impl Spent {
    /// A question went out.
    pub(crate) fn sent(&mut self) {
        self.untold += 1;
    }

    /// Reads one line of the stream of `claude`.
    pub(crate) fn read(&mut self, line: &Value) {
        if line["type"] == "assistant" {
            // One answer comes in several lines, with the same id.
            let id = line["message"]["id"].as_str().unwrap_or_default();
            if self.trips == 0 || self.answer.0 != id {
                self.trips += 1;
                self.answer = (id.to_string(), 0);
            }
            if let Some(wrote) = line["message"]["usage"]["output_tokens"].as_u64().filter(|n| *n > self.answer.1) {
                self.tokens_out = Some(self.tokens_out.unwrap_or(0) + wrote - self.answer.1);
                self.answer.1 = wrote;
            }
        } else if line["type"] == "result" {
            self.trips = self.trips.max(1);
            if let Some(all) = line["usage"]["output_tokens"].as_u64() {
                self.tokens_out = Some(all);
                self.untold = 0;
            }
        }
    }
}

#[derive(Debug)]
struct Running {
    started: Instant,
    /// The generation its task runs under: what an older one still does is not counted here.
    epoch: Option<u64>,
    engine: DiveEngine,
    path: Option<Path>,
    routed: Option<Duration>,
    climbed: Option<Duration>,
    first_act: Option<Duration>,
    acts: u32,
    model: Spent,
    spent: [Duration; PARTS],
    /// How many of each part are under way, and up to when their time was counted.
    open: [u32; PARTS],
    counted: Instant,
}

impl Running {
    /// Gives the time since the last call to the part it belongs to. Call it before `open` changes.
    fn count(&mut self, now: Instant) {
        let took = now.saturating_duration_since(self.counted);
        self.counted = self.counted.max(now);
        let open = |part: &Part| self.open[*part as usize] > 0;
        let mut gets = Vec::new();
        if open(&Part::Asked) {
            gets.push(Part::Asked);
        } else {
            gets.extend([Part::Hands, Part::Picture, Part::Tree, Part::Model].into_iter().find(open));
            gets.extend([Part::Settle, Part::Aim].into_iter().filter(open));
        }
        for part in gets {
            self.spent[part as usize] += took;
        }
    }

    /// Since Enter, without the waits for the user.
    fn until(&mut self, at: Instant) -> Duration {
        self.count(at);
        at.saturating_duration_since(self.started).saturating_sub(self.spent[Part::Asked as usize])
    }

    fn event(&mut self, end: End) -> Value {
        // What is still under way ends here too, and a model at work never tells what it took.
        let whole = self.until(Instant::now());
        self.model.untold += self.open[Part::Model as usize];
        let ms = |d: Duration| d.as_millis() as u64;
        let part = |p: Part| ms(self.spent[p as usize]);
        json!({
            "path": self.path.map(|p| p as u8),
            "engine": u8::from(self.engine == DiveEngine::Gemini),
            "end": end as u8,
            "routed_ms": self.routed.map(ms),
            "climbed_ms": self.climbed.map(ms),
            "picture_ms": part(Part::Picture),
            "tree_ms": part(Part::Tree),
            "model_ms": part(Part::Model),
            "trips": self.model.trips,
            "tokens_out": self.model.tokens_out,
            "untold": self.model.untold,
            "hands_ms": part(Part::Hands),
            "settle_ms": part(Part::Settle),
            "aim_ms": part(Part::Aim),
            "first_act_ms": self.first_act.map(ms),
            "acts": self.acts,
            "asked_ms": part(Part::Asked),
            "end_ms": ms(whole),
        })
    }
}

/// The clock of the request under way. Cloning shares it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Times(Arc<Mutex<Option<Running>>>);

impl Times {
    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `true` when `epoch` is of the request under way.
    fn of_task(&self, epoch: Option<u64>, note: impl FnOnce(&mut Running)) -> bool {
        let mut running = self.lock();
        let Some(running) = running.as_mut().filter(|r| epoch.is_some() && r.epoch == epoch) else { return false };
        note(running);
        true
    }

    /// Enter was pressed at `at`.
    pub(crate) fn start(&self, at: Instant, engine: DiveEngine) {
        *self.lock() = Some(Running {
            started: at,
            epoch: None,
            engine,
            path: None,
            routed: None,
            climbed: None,
            first_act: None,
            acts: 0,
            model: Spent::default(),
            spent: [Duration::ZERO; PARTS],
            open: [0; PARTS],
            counted: at,
        });
    }

    /// The path is chosen, and the work goes on under `epoch`.
    pub(crate) fn routed(&self, epoch: u64, path: Path) {
        if let Some(running) = self.lock().as_mut() {
            running.epoch = Some(epoch);
            running.path = Some(path);
            running.routed = Some(running.until(Instant::now()));
        }
    }

    /// The fast model could not do it, and the slow one goes on with the same request. It counts as a slow
    /// one from here, and `climbed_ms` tells it from one that began there.
    #[allow(dead_code)]
    pub(crate) fn climbed(&self, epoch: u64) {
        self.of_task(Some(epoch), |r| {
            r.path = Some(Path::Deep);
            r.climbed = Some(r.until(Instant::now()));
        });
    }

    /// What one question to the model took.
    pub(crate) fn model(&self, epoch: u64, spent: Spent) {
        self.of_task(Some(epoch), |r| {
            r.model.trips += spent.trips;
            r.model.untold += spent.untold;
            r.model.tokens_out = match (r.model.tokens_out, spent.tokens_out) {
                (Some(before), Some(now)) => Some(before + now),
                (before, now) => before.or(now),
            };
        });
    }

    /// The marks of the work of `epoch`; with `None`, of nobody's request.
    pub(crate) fn of(&self, epoch: Option<u64>) -> Marks {
        Marks { times: self.clone(), epoch }
    }

    /// The request is over: its event, once.
    pub(crate) fn end(&self, end: End) -> Option<Value> {
        self.lock().take().map(|mut running| running.event(end))
    }
}

/// What a piece of work writes down. It never waits.
#[derive(Debug, Clone)]
pub(crate) struct Marks {
    times: Times,
    epoch: Option<u64>,
}

impl Marks {
    /// What was sent at `at` was accepted: one batch of input, a window action, an app, or a whole scroll.
    pub(crate) fn acted(&self, at: Instant) {
        self.times.of_task(self.epoch, |r| {
            r.acts += 1;
            if r.first_act.is_none() {
                let asked = r.spent[Part::Asked as usize];
                r.first_act = Some(at.saturating_duration_since(r.started).saturating_sub(asked));
            }
        });
    }

    /// Counts for `part` until what it gives back is dropped, whichever way the work ends.
    pub(crate) fn part(&self, part: Part) -> Lap {
        let counts = self.times.of_task(self.epoch, |r| {
            r.count(Instant::now());
            r.open[part as usize] += 1;
        });
        Lap { marks: self.clone(), part, counts }
    }
}

/// A part of a request under way.
#[must_use]
pub(crate) struct Lap {
    marks: Marks,
    part: Part,
    /// It began within the request.
    counts: bool,
}

impl Drop for Lap {
    fn drop(&mut self) {
        if self.counts {
            self.marks.times.of_task(self.marks.epoch, |r| {
                r.count(Instant::now());
                // Never below zero, and never a panic: this runs while something else may be unwinding.
                let open = &mut r.open[self.part as usize];
                *open = open.saturating_sub(1);
            });
        }
    }
}

/// The marks of the running task: of the typed request it is part of, or of nobody's. A client of the
/// socket that is not the model of the request works for itself.
pub(crate) async fn mine(shared: &Arc<AsyncMutex<SharedState>>) -> Marks {
    let times = { shared.lock().await.times.clone() };
    times.of(own_task())
}

/// [`Marks::part`] for the running task.
pub(crate) async fn part(shared: &Arc<AsyncMutex<SharedState>>, part: Part) -> Lap {
    mine(shared).await.part(part)
}

/// The table of `lume-dived --times`: numbers only.
pub(crate) fn table(events: &[Value]) -> String {
    const ALWAYS: [&str; 2] = ["routed_ms", "end_ms"];
    let all: Vec<&Value> = events.iter().filter(|e| e["ev"] == "turn.times" && e["end"] != End::Replaced as u8).collect();
    let paths = [(Path::Shortcut, "shortcut"), (Path::Fast, "fast"), (Path::Deep, "deep")];
    let early = all.iter().filter(|e| !paths.iter().any(|(path, _)| e["path"] == *path as u8)).count();
    let mut out = format!("typed requests: {}\n", all.len());
    if early > 0 {
        out.push_str(&format!("over before a path was chosen: {early}\n"));
    }
    for (path, name) in paths {
        let of_path: Vec<&Value> = all.iter().copied().filter(|e| e["path"] == path as u8).collect();
        if of_path.is_empty() {
            continue;
        }
        let failed = of_path.iter().filter(|e| e["end"] != End::Done as u8).count();
        out.push_str(&format!("\n{name}: {} ({failed} not done)\n{:<14}{:>5}{:>9}{:>9}{:>9}\n", of_path.len(), "", "n", "min", "median", "max"));
        for key in [
            "routed_ms", "climbed_ms", "picture_ms", "tree_ms", "model_ms", "trips", "tokens_out", "untold", "hands_ms",
            "settle_ms", "aim_ms", "first_act_ms", "acts", "asked_ms", "end_ms",
        ] {
            let mut values: Vec<u64> = of_path.iter().filter_map(|e| e[key].as_u64()).collect();
            values.sort_unstable();
            let (Some(min), Some(max)) = (values.first(), values.last()) else { continue };
            if *max > 0 || ALWAYS.contains(&key) {
                out.push_str(&format!("{key:<14}{:>5}{min:>9}{:>9}{max:>9}\n", values.len(), values[values.len() / 2]));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request of generation 7 on the fast path, and its marks.
    fn running() -> (Times, Marks) {
        let times = Times::default();
        times.start(Instant::now(), DiveEngine::Claude);
        times.routed(7, Path::Fast);
        let marks = times.of(Some(7));
        (times, marks)
    }

    fn wait(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn ms(event: &Value, key: &str) -> u64 {
        event[key].as_u64().unwrap()
    }

    #[test]
    fn the_wait_for_the_user_is_counted_apart() {
        let (times, marks) = running();
        {
            let _hands = marks.part(Part::Hands);
            {
                let _asked = marks.part(Part::Asked);
                wait(200);
            }
            marks.acted(Instant::now());
        }
        let event = times.end(End::Done).unwrap();
        assert!(ms(&event, "asked_ms") >= 200, "{event}");
        for key in ["hands_ms", "first_act_ms", "end_ms"] {
            assert!(ms(&event, key) < 150, "{key}: {event}");
        }
    }

    #[test]
    fn a_model_with_tools_is_not_charged_for_what_the_dive_does() {
        let (times, marks) = running();
        {
            let _model = marks.part(Part::Model);
            wait(20);
            let _hands = marks.part(Part::Hands);
            wait(200);
        }
        let event = times.end(End::Done).unwrap();
        assert!(ms(&event, "hands_ms") >= 200 && (20..150).contains(&ms(&event, "model_ms")), "{event}");
    }

    #[test]
    fn two_tools_at_once_count_once() {
        let (times, marks) = running();
        {
            let _model = marks.part(Part::Model);
            let picture = marks.part(Part::Picture);
            let _tree = marks.part(Part::Tree);
            wait(100);
            drop(picture);
            wait(100);
        }
        let event = times.end(End::Done).unwrap();
        let (picture, tree) = (ms(&event, "picture_ms"), ms(&event, "tree_ms"));
        assert!(picture >= 100 && tree >= 100 && picture + tree + ms(&event, "model_ms") <= ms(&event, "end_ms"), "{event}");
    }

    #[test]
    fn what_is_under_way_when_the_request_ends_is_counted() {
        // Esc twice in the middle of a tool, or of a question of the Dive
        for (part, key) in [(Part::Hands, "hands_ms"), (Part::Asked, "asked_ms")] {
            let (times, marks) = running();
            let _model = marks.part(Part::Model);
            let _part = marks.part(part);
            wait(200);
            let event = times.end(End::NotDone).unwrap();
            assert!(ms(&event, key) >= 200 && ms(&event, "model_ms") < 150, "{event}");
            assert_eq!((&event["tokens_out"], ms(&event, "untold")), (&Value::Null, 1), "the model never told");
        }
    }

    #[test]
    fn what_an_older_request_still_does_counts_for_none() {
        let (times, marks) = running();
        let old = marks.part(Part::Hands);
        times.start(Instant::now(), DiveEngine::Gemini);
        times.routed(8, Path::Deep);
        wait(5);
        drop(old);
        marks.acted(Instant::now());
        times.model(7, Spent { trips: 3, tokens_out: Some(90), untold: 0, ..Spent::default() });
        times.of(None).acted(Instant::now());
        let event = times.end(End::NotDone).unwrap();
        assert_eq!((ms(&event, "hands_ms"), ms(&event, "acts"), ms(&event, "trips")), (0, 0, 0));
        assert_eq!((&event["first_act_ms"], ms(&event, "path"), ms(&event, "engine"), ms(&event, "end")), (&Value::Null, 2, 1, 1));
        assert!(times.end(End::Done).is_none(), "it is told once");
    }

    #[test]
    fn the_end_of_an_older_part_does_not_end_the_same_part_of_the_new_request() {
        let (times, marks) = running();
        let old = marks.part(Part::Hands);
        times.start(Instant::now(), DiveEngine::Claude);
        times.routed(8, Path::Fast);
        let new = times.of(Some(8)).part(Part::Hands);
        drop(old);
        wait(100);
        drop(new);
        let event = times.end(End::Done).unwrap();
        assert!(ms(&event, "hands_ms") >= 100, "{event}");
    }

    #[test]
    fn a_climb_keeps_when_the_path_was_chosen() {
        let (times, _marks) = running();
        wait(200);
        times.climbed(7);
        let event = times.end(End::Done).unwrap();
        assert!(ms(&event, "path") == 2 && ms(&event, "climbed_ms") >= 200 && ms(&event, "routed_ms") < 150, "{event}");
    }

    #[test]
    fn what_the_model_did_not_tell_is_not_zero() {
        let said = |id: &str, wrote: u64| json!({ "type": "assistant", "message": { "id": id, "usage": { "output_tokens": wrote } } });
        let mut spent = Spent::default();
        assert_eq!((spent.trips, spent.tokens_out, spent.untold), (0, None, 0), "nothing was asked");
        spent.sent();
        assert_eq!((spent.trips, spent.tokens_out, spent.untold), (0, None, 1));
        for line in [said("a", 4), said("a", 10), said("b", 20)] {
            spent.read(&line);
        }
        assert_eq!((spent.trips, spent.tokens_out, spent.untold), (2, Some(30), 1), "cut in the middle");
        spent.read(&json!({ "type": "result", "usage": { "output_tokens": 42 } }));
        assert_eq!((spent.trips, spent.tokens_out, spent.untold), (2, Some(42), 0), "the last word is the total");
        let mut silent = Spent::default();
        silent.sent();
        silent.read(&json!({ "type": "result", "result": "ok" }));
        assert_eq!((silent.trips, silent.tokens_out, silent.untold), (1, None, 1));

        let (times, _marks) = running();
        times.model(7, spent);
        times.model(7, silent);
        let event = times.end(End::Done).unwrap();
        assert_eq!((ms(&event, "trips"), ms(&event, "tokens_out"), ms(&event, "untold")), (3, 42, 1));
    }

    #[test]
    fn the_table_leaves_out_what_was_replaced() {
        let event = |path: u8, end: u8, took: u64| json!({ "ev": "turn.times", "path": path, "end": end, "end_ms": took, "asked_ms": 0 });
        let shown = table(&[event(1, 0, 1500), event(1, 1, 900), event(1, 2, 77_777), event(2, 0, 9000), json!({ "ev": "x", "end_ms": 5 })]);
        assert!(shown.contains("typed requests: 3") && shown.contains("fast: 2 (1 not done)") && shown.contains("deep: 1 (0"), "{shown}");
        assert!(shown.contains("900") && !shown.contains("77777") && !shown.contains("asked_ms") && !shown.contains("shortcut"), "{shown}");
        assert!(!shown.contains("before a path"), "{shown}");
    }

    #[test]
    fn the_table_shows_no_word_whatever_the_file_holds() {
        let shown = table(&[
            json!("segredo"),
            json!({ "ev": "turn.times", "path": "segredo", "end": "segredo", "end_ms": 5 }),
            json!({ "ev": "turn.times", "path": 1, "end": 0, "end_ms": "segredo", "routed_ms": 0, "segredo": 8, "trips": ["segredo"] }),
            json!({ "ev": "turn.times", "path": null, "end": 1, "end_ms": 12 }),
        ]);
        assert!(!shown.contains("segredo") && shown.contains("before a path was chosen: 2") && shown.contains("routed_ms"), "{shown}");
        assert_eq!(table(&crate::trace::read_events(7)), "typed requests: 0\n", "no file at all");
    }
}
