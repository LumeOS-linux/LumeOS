// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the time of a typed request goes, from Enter to its end.
//!
//! Each request leaves one `turn.times` event with numbers and nothing else: no word of the user, the
//! screen or the model. `lume-dived --times` sums them up in a table that can be shown to anyone.
//!
//! The clock stands still while the Dive waits for an answer of the user ([`Part::Asked`]): that time is
//! only in `asked_ms`, and in none of the others.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lume_dive_core::config::DiveEngine;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::daemon::{SharedState, task_gen};

/// What the time goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The picture of the screen, with the list of windows read for it.
    Picture,
    /// The buttons and fields of the window in front.
    Tree,
    /// From what is sent to the model to the end of its answer.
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

#[derive(Debug)]
struct Running {
    started: Instant,
    /// The generation its task runs under: what an older one still does is not counted here.
    epoch: Option<u64>,
    engine: DiveEngine,
    path: Option<Path>,
    routed: Option<Duration>,
    first_act: Option<Duration>,
    acts: u32,
    trips: u32,
    tokens_out: u64,
    spent: [Duration; PARTS],
}

impl Running {
    fn asked(&self) -> Duration {
        self.spent[Part::Asked as usize]
    }

    /// Since Enter, without the waits for the user.
    fn until(&self, at: Instant) -> Duration {
        at.saturating_duration_since(self.started).saturating_sub(self.asked())
    }

    fn event(&self, end: End) -> Value {
        let ms = |d: Duration| d.as_millis() as u64;
        let part = |p: Part| ms(self.spent[p as usize]);
        json!({
            "path": self.path.map(|p| p as u8),
            "engine": u8::from(self.engine == DiveEngine::Gemini),
            "end": end as u8,
            "routed_ms": self.routed.map(ms),
            "picture_ms": part(Part::Picture),
            "tree_ms": part(Part::Tree),
            "model_ms": part(Part::Model),
            "trips": self.trips,
            "tokens_out": self.tokens_out,
            "hands_ms": part(Part::Hands),
            "settle_ms": part(Part::Settle),
            "aim_ms": part(Part::Aim),
            "first_act_ms": self.first_act.map(ms),
            "acts": self.acts,
            "asked_ms": part(Part::Asked),
            "end_ms": ms(self.until(Instant::now())),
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

    fn of_task(&self, epoch: u64, note: impl FnOnce(&mut Running)) {
        if let Some(running) = self.lock().as_mut().filter(|r| r.epoch == Some(epoch)) {
            note(running);
        }
    }

    /// Enter was pressed at `at`.
    pub(crate) fn start(&self, at: Instant, engine: DiveEngine) {
        *self.lock() = Some(Running {
            started: at,
            epoch: None,
            engine,
            path: None,
            routed: None,
            first_act: None,
            acts: 0,
            trips: 0,
            tokens_out: 0,
            spent: [Duration::ZERO; PARTS],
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

    /// An act sent at `at` was accepted.
    pub(crate) fn acted(&self, epoch: u64, at: Instant) {
        self.of_task(epoch, |r| {
            r.acts += 1;
            r.first_act = r.first_act.or(Some(r.until(at)));
        });
    }

    /// The model was asked `trips` times and wrote `tokens_out`.
    pub(crate) fn model(&self, epoch: u64, trips: u32, tokens_out: u64) {
        self.of_task(epoch, |r| {
            r.trips += trips;
            r.tokens_out += tokens_out;
        });
    }

    /// Counts for `part` until what it gives back is dropped, whichever way the work ends.
    pub(crate) fn part(&self, epoch: u64, part: Part) -> Lap {
        let mut lap = Lap { times: self.clone(), epoch, part, started: Instant::now(), asked: Duration::ZERO, others: None };
        self.of_task(epoch, |r| lap.asked = r.asked());
        lap
    }

    /// A model that works by itself: what it asks the Dive to do meanwhile is not its time.
    pub(crate) fn model_at_work(&self, epoch: u64) -> Lap {
        let mut lap = self.part(epoch, Part::Model);
        self.of_task(epoch, |r| lap.others = Some(others(r)));
        lap
    }

    /// The request is over: its event, once.
    pub(crate) fn end(&self, end: End) -> Option<Value> {
        self.lock().take().map(|running| running.event(end))
    }
}

fn others(r: &Running) -> Duration {
    [Part::Picture, Part::Tree, Part::Hands].iter().map(|p| r.spent[*p as usize]).sum()
}

/// A part of a request under way.
#[must_use]
pub(crate) struct Lap {
    times: Times,
    epoch: u64,
    part: Part,
    started: Instant,
    asked: Duration,
    others: Option<Duration>,
}

impl Drop for Lap {
    fn drop(&mut self) {
        self.times.of_task(self.epoch, |r| {
            let mut took = self.started.elapsed();
            if self.part != Part::Asked {
                took = took.saturating_sub(r.asked().saturating_sub(self.asked));
            }
            if let Some(before) = self.others {
                took = took.saturating_sub(others(r).saturating_sub(before));
            }
            r.spent[self.part as usize] += took;
        });
    }
}

/// [`Times::part`] for the running task.
pub(crate) async fn part(shared: &Arc<AsyncMutex<SharedState>>, part: Part) -> Lap {
    let epoch = task_gen(shared).await;
    let times = { shared.lock().await.times.clone() };
    times.part(epoch, part)
}

/// [`Times::acted`] for the running task.
pub(crate) async fn acted(shared: &Arc<AsyncMutex<SharedState>>, at: Instant) {
    let epoch = task_gen(shared).await;
    let times = { shared.lock().await.times.clone() };
    times.acted(epoch, at);
}

/// The table of `lume-dived --times`: numbers only.
pub(crate) fn table(events: &[Value]) -> String {
    let all: Vec<&Value> = events.iter().filter(|e| e["ev"] == "turn.times" && e["end"] != End::Replaced as u8).collect();
    let mut out = format!("typed requests: {}\n", all.len());
    for (path, name) in [(Path::Shortcut, "shortcut"), (Path::Fast, "fast"), (Path::Deep, "deep")] {
        let of_path: Vec<&Value> = all.iter().copied().filter(|e| e["path"] == path as u8).collect();
        if of_path.is_empty() {
            continue;
        }
        let failed = of_path.iter().filter(|e| e["end"] != End::Done as u8).count();
        out.push_str(&format!("\n{name}: {} ({failed} not done)\n{:<14}{:>5}{:>9}{:>9}{:>9}\n", of_path.len(), "", "n", "min", "median", "max"));
        for key in [
            "routed_ms", "picture_ms", "tree_ms", "model_ms", "trips", "tokens_out", "hands_ms", "settle_ms", "aim_ms",
            "first_act_ms", "acts", "asked_ms", "end_ms",
        ] {
            let mut values: Vec<u64> = of_path.iter().filter_map(|e| e[key].as_u64()).collect();
            values.sort_unstable();
            let (Some(min), Some(max)) = (values.first(), values.last()) else { continue };
            if *max > 0 {
                out.push_str(&format!("{key:<14}{:>5}{min:>9}{:>9}{max:>9}\n", values.len(), values[values.len() / 2]));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(times: &Times) {
        times.start(Instant::now(), DiveEngine::Claude);
        times.routed(7, Path::Fast);
    }

    fn wait(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn ms(event: &Value, key: &str) -> u64 {
        event[key].as_u64().unwrap()
    }

    #[test]
    fn the_wait_for_the_user_is_counted_apart() {
        let times = Times::default();
        running(&times);
        {
            let _hands = times.part(7, Part::Hands);
            {
                let _asked = times.part(7, Part::Asked);
                wait(200);
            }
            times.acted(7, Instant::now());
        }
        let event = times.end(End::Done).unwrap();
        assert!(ms(&event, "asked_ms") >= 200, "{event}");
        for key in ["hands_ms", "first_act_ms", "end_ms"] {
            assert!(ms(&event, key) < 150, "{key}: {event}");
        }
    }

    #[test]
    fn a_model_with_tools_is_not_charged_for_what_the_dive_does() {
        let times = Times::default();
        running(&times);
        {
            let _model = times.model_at_work(7);
            wait(20);
            let _hands = times.part(7, Part::Hands);
            wait(200);
        }
        let event = times.end(End::Done).unwrap();
        assert!(ms(&event, "hands_ms") >= 200 && (20..150).contains(&ms(&event, "model_ms")), "{event}");
    }

    #[test]
    fn what_an_older_request_still_does_counts_for_none() {
        let times = Times::default();
        running(&times);
        let old = times.part(7, Part::Hands);
        times.start(Instant::now(), DiveEngine::Gemini);
        times.routed(8, Path::Deep);
        wait(5);
        drop(old);
        times.acted(7, Instant::now());
        times.model(7, 3, 90);
        let event = times.end(End::NotDone).unwrap();
        assert_eq!((ms(&event, "hands_ms"), ms(&event, "acts"), ms(&event, "trips")), (0, 0, 0));
        assert_eq!((&event["first_act_ms"], ms(&event, "path"), ms(&event, "engine"), ms(&event, "end")), (&Value::Null, 2, 1, 1));
        assert!(times.end(End::Done).is_none(), "it is told once");
    }

    #[test]
    fn the_table_leaves_out_what_was_replaced() {
        let event = |path: u8, end: u8, took: u64| json!({ "ev": "turn.times", "path": path, "end": end, "end_ms": took, "asked_ms": 0 });
        let shown = table(&[event(1, 0, 1500), event(1, 1, 900), event(1, 2, 77_777), event(2, 0, 9000), json!({ "ev": "x", "end_ms": 5 })]);
        assert!(shown.contains("typed requests: 3") && shown.contains("fast: 2 (1 not done)") && shown.contains("deep: 1 (0"), "{shown}");
        assert!(shown.contains("900") && !shown.contains("77777") && !shown.contains("asked_ms") && !shown.contains("shortcut"), "{shown}");
    }
}
