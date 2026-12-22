// SPDX-License-Identifier: GPL-3.0-or-later
//! The `wait` step: until words show up, until they go away, or until the screen stands still.
//!
//! What comes after it in the same batch goes out without asking the model again, so a countdown costs no
//! round trip. The words may be of the page or of the user: they go to no trace, no error and no cursor.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lume_wm::WmState;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::actions::{focused_window, fresh_wm, glance, or_stopped, show_cursor};
use crate::daemon::{Pinned, STOPPED, SharedState, arm_kill_switch, task_gen};
use crate::router::normalize_pt;
use crate::scene::Scene;
use crate::times::{self, Part};
use crate::trace;

const USUAL: Duration = Duration::from_secs(10);
/// The longest wait, and all the waits of a batch together.
pub(crate) const LONGEST: Duration = Duration::from_secs(30);
const LOOK_EVERY: Duration = Duration::from_millis(40);
/// The list of the controls costs more than the texts, and a countdown is a text.
const LIST_EVERY: Duration = Duration::from_millis(250);
/// Long texts that were read already are read again this often, short ones at every look.
const ALL_EVERY: Duration = Duration::from_secs(1);
const STILL: Duration = Duration::from_millis(700);
/// Looks in a row without the words: a page that is drawn again shows nothing for a moment.
const GONE_LOOKS: u32 = 3;
/// The label of the cursor goes away by itself after 5.5 s.
const CURSOR_EVERY: Duration = Duration::from_secs(4);

pub(crate) const NEVER: &str = "the wait is over and what you waited for did not show up, so nothing after it was done";
pub(crate) const STILL_THERE: &str = "the wait is over and what had to go away is still there, so nothing after it was done";
pub(crate) const STILL_LOADING: &str = "the wait is over and the page is still loading, so nothing after it was done";
pub(crate) const SPENT: &str = "the wait is over before it began: the waits of one batch take 30 s at most together, so nothing \
     after it was done. Look, and wait again if it is not time yet";
pub(crate) const TELLS_NOTHING: &str = "the wait is over, and this window does not tell what it says, so nobody knows whether \
     it happened, and nothing after it was done: look at the picture";
/// What comes after it was meant for the moment of the change, and that one was missed or is still to come.
pub(crate) const ALREADY: &str = "what you waited for was so already when the wait began, so what comes after it was not sent. \
     Look: if it is time, go on now without a wait; if not, wait for words that are only there then";
pub(crate) const ELSEWHERE: &str = "stopped waiting: another window came in front, so nothing after the wait was done";

/// What the waits of one batch took so far.
#[derive(Default)]
pub(crate) struct Spent(Duration);

impl Spent {
    /// How long the next wait may be, of the `limit` it asks for.
    pub(crate) fn left(&self, limit: Duration) -> Result<Duration, String> {
        #[cfg(test)]
        let longest = tests::LONGEST_NOW.get().unwrap_or(LONGEST);
        #[cfg(not(test))]
        let longest = LONGEST;
        let left = longest.saturating_sub(self.0);
        if left.is_zero() { Err(SPENT.into()) } else { Ok(limit.min(left)) }
    }

    pub(crate) fn add(&mut self, took: Duration) {
        self.0 += took;
    }

    /// Something was waited for.
    pub(crate) fn any(&self) -> bool {
        !self.0.is_zero()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Until {
    Shows(String),
    Gone(String),
    Still,
}

/// Reads the fields of a `wait` step.
pub(crate) fn parse(raw: &Value) -> Result<(Until, Duration), String> {
    let words = |key: &str| raw[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let seconds = raw["seconds"].as_f64().or_else(|| raw["seconds"].as_str().and_then(|s| s.trim().parse().ok()));
    let seconds = seconds.filter(|n: &f64| n.is_finite()).unwrap_or(USUAL.as_secs_f64());
    let until = match (words("for"), words("gone")) {
        (Some(_), Some(_)) => return Err("wait takes `for` or `gone`, not both".into()),
        (Some(words), None) => Until::Shows(words),
        (None, Some(words)) => Until::Gone(words),
        (None, None) => Until::Still,
    };
    Ok((until, Duration::from_secs_f64(seconds.clamp(0.1, LONGEST.as_secs_f64()))))
}

/// Whether `said` has `wanted` in it, as whole words and whatever their case: "Go!" is not in "Google".
fn says(said: &str, wanted: &str) -> bool {
    let (told, words) = (normalize_pt(said), normalize_pt(wanted));
    if words.is_empty() {
        return said.contains(wanted.trim());
    }
    format!(" {told} ").contains(&format!(" {words} "))
}

/// One look at the window.
struct Look {
    /// The words are there.
    found: bool,
    /// Its texts could be read.
    read: bool,
    /// All of them were, so that words that were not found are not there.
    whole: bool,
    loading: bool,
    content: u64,
}

/// Decides, look by look, when the wait is over.
#[derive(Default)]
struct Watch {
    /// A look found it the other way round, so the change came during the wait.
    was_not: bool,
    absent: u32,
    still: Option<(u64, Instant)>,
}

impl Watch {
    /// `Some` when it is over, and whether it was so from the beginning.
    fn over(&mut self, until: &Until, look: &Look, at: Instant) -> Option<bool> {
        match until {
            Until::Shows(_) => {
                self.was_not |= !look.found && look.read;
                look.found.then_some(!self.was_not)
            }
            Until::Gone(_) => {
                self.was_not |= look.found;
                self.absent = if !look.found && look.whole { self.absent + 1 } else { 0 };
                (self.absent >= GONE_LOOKS).then_some(!self.was_not)
            }
            Until::Still => {
                let since = self.still.filter(|(content, _)| *content == look.content && !look.loading).map_or(at, |(_, since)| since);
                self.still = Some((look.content, since));
                (at.saturating_duration_since(since) >= STILL).then_some(false)
            }
        }
    }
}

/// A wait that ended well.
pub(crate) struct Waited {
    /// The window as it was then, and its place.
    pub(crate) scene: Arc<Scene>,
    pub(crate) window: Pinned,
    /// It was so from the beginning.
    pub(crate) already: bool,
    /// For the model.
    pub(crate) line: String,
}

/// Looks at `window` until it is as `until` says. Another window in front ends it, unless `follows` knows it for one
/// that the step before opened. So does a stop, and the lock screen: both come through the lease, which it holds.
pub(crate) async fn wait_until(
    shared: &Arc<Mutex<SharedState>>,
    until: &Until,
    limit: Duration,
    window: &Pinned,
    follows: &(dyn Fn(&WmState, &str) -> bool + Sync),
) -> Result<Waited, String> {
    let _time = times::part(shared, Part::Settle).await;
    let started = Instant::now();
    let (halt, epoch) = ({ Arc::clone(&shared.lock().await.halt) }, task_gen(shared).await);
    let stopped = || halt.load(Ordering::Acquire) != epoch;
    let client = { shared.lock().await.scene_client.clone() };
    let mut window = window.clone();
    let mut watch = Watch::default();
    let mut listed: Option<(Arc<Scene>, Instant)> = None;
    let mut texts = HashMap::new();
    let mut tells = false;
    let looks = async {
        arm_kill_switch(shared).await?;
        let (mut read_all, mut shown): (Option<Instant>, Option<Instant>) = (None, None);
        let is_due = |last: Option<Instant>, every: Duration| last.is_none_or(|at| at.elapsed() >= every);
        loop {
            let wm = fresh_wm(shared).await;
            // While no window has the keyboard, as for a moment between two, nothing is over.
            if let Some(front) = focused_window(&wm) {
                if front.id != window.id {
                    if !follows(&wm, &front.id) {
                        return Err(ELSEWHERE.to_string());
                    }
                    window = Pinned::anywhere(&front.id);
                    (listed, read_all) = (None, None);
                    texts.clear();
                }
                if is_due(shown, CURSOR_EVERY) {
                    let (x, y) = { shared.lock().await.agent_cursor_pos };
                    show_cursor(shared, (f64::from(x), f64::from(y)), "Esperando…", false).await;
                    shown = Some(Instant::now());
                }
                let scene = match &listed {
                    Some((scene, at)) if at.elapsed() < LIST_EVERY => Arc::clone(scene),
                    _ => glance(shared, &wm).await,
                };
                if !listed.as_ref().is_some_and(|(old, _)| Arc::ptr_eq(old, &scene)) {
                    listed = Some((Arc::clone(&scene), Instant::now()));
                }
                let mut look = Look { found: false, read: false, whole: false, loading: scene.loading, content: scene.content() };
                if let Until::Shows(words) | Until::Gone(words) = until {
                    let all = is_due(read_all, ALL_EVERY);
                    let whole = client.texts_now(&scene, &mut texts, all).await;
                    if all && whole.is_some() {
                        read_all = Some(Instant::now());
                    }
                    let controls = scene.elements.iter().filter(|e| !e.offscreen).map(|e| &e.name);
                    look.found = controls.chain(texts.values()).any(|said| says(said, words));
                    (look.read, look.whole) = (whole.is_some(), whole == Some(true));
                }
                tells |= look.read || !scene.elements.is_empty();
                if let Some(already) = watch.over(until, &look, Instant::now()) {
                    return Ok((scene, already));
                }
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    };
    // The limit and a stop hold in the middle of a look too.
    let ended = or_stopped(tokio::time::timeout(limit, looks), &stopped).await;
    let took = started.elapsed().as_secs_f64();
    let outcome = match ended {
        None => Err(STOPPED.to_string()),
        Some(Ok(Err(why))) => Err(why),
        Some(Ok(Ok((scene, already)))) => {
            let line = match until {
                _ if already => "waited for nothing: it was so already".to_string(),
                Until::Shows(_) => format!("waited {took:.1} s until it showed up"),
                Until::Gone(_) => format!("waited {took:.1} s until it was gone"),
                Until::Still => format!("waited {took:.1} s until the screen stood still"),
            };
            Ok(Waited { scene, window, already, line })
        }
        Some(Err(_)) => match (until, listed) {
            // Something that moves all the time, as an advertisement, is no reason to stop.
            (Until::Still, Some((scene, _))) if !scene.loading => {
                Ok(Waited { scene, window, already: false, line: format!("waited {took:.1} s, and the screen is still changing") })
            }
            (Until::Still, _) => Err(STILL_LOADING.into()),
            _ if !tells => Err(TELLS_NOTHING.into()),
            (Until::Shows(_), _) => Err(NEVER.into()),
            (Until::Gone(_), _) => Err(STILL_THERE.into()),
        },
    };
    trace::emit(
        "wait.done",
        json!({
            "for": match until { Until::Shows(_) => "shows", Until::Gone(_) => "gone", Until::Still => "still" },
            "ms": started.elapsed().as_millis() as u64,
            "already": outcome.as_ref().is_ok_and(|waited| waited.already),
            "error": outcome.as_ref().err(),
        }),
    );
    outcome
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// Stands for [`LONGEST`] in the total of a batch.
        pub(crate) static LONGEST_NOW: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn the_waits_of_a_batch_share_thirty_seconds() {
        // what each asks for, what it gets, and what it took, in ms
        let mut spent = Spent::default();
        assert!(!spent.any());
        for (asks, gets, took) in [(20_000, 20_000, 12_000), (30_000, 18_000, 17_000), (500, 500, 200), (10_000, 800, 800)] {
            assert_eq!(spent.left(Duration::from_millis(asks)), Ok(Duration::from_millis(gets)));
            spent.add(Duration::from_millis(took));
        }
        assert_eq!(spent.left(Duration::from_millis(100)), Err(SPENT.into()));
        // the last look may end a little late
        spent.add(Duration::from_millis(40));
        assert_eq!(spent.left(Duration::from_millis(100)), Err(SPENT.into()));
    }

    #[test]
    fn a_wait_has_a_limit_and_one_condition() {
        let read = |raw: Value| parse(&raw).map(|(until, limit)| (until, limit.as_secs_f64()));
        assert_eq!(read(json!({ "for": "Go!", "seconds": 15 })), Ok((Until::Shows("Go!".into()), 15.0)));
        assert_eq!(read(json!({ "for": " Go! ", "seconds": 9999 })), Ok((Until::Shows("Go!".into()), 30.0)));
        assert_eq!(read(json!({ "gone": "Carregando", "seconds": "NaN" })), Ok((Until::Gone("Carregando".into()), 10.0)));
        assert_eq!(read(json!({ "for": "", "seconds": -3 })), Ok((Until::Still, 0.1)));
        assert!(read(json!({ "for": "a", "gone": "b" })).is_err());
    }

    #[test]
    fn only_whole_words_count() {
        assert!(says("GO", "Go!") && says("3, 2, 1, go!", "Go!") && says("A corrida começou.", "corrida comecou"));
        assert!(!says("Google", "Go!") && !says("Vá logo", "go") && !says("", "go") && says("▶", "▶") && !says("oi", "▶"));
    }

    fn look(found: bool) -> Look {
        Look { found, read: true, whole: true, loading: false, content: 1 }
    }

    #[test]
    fn what_was_there_from_the_beginning_is_told_apart() {
        let (shows, gone, now) = (Until::Shows("x".into()), Until::Gone("x".into()), Instant::now());
        let ends = |until: &Until, looks: &[Look]| {
            let mut watch = Watch::default();
            looks.iter().map(|look| watch.over(until, look, now)).collect::<Vec<_>>()
        };
        assert_eq!(ends(&shows, &[look(true)]), [Some(true)]);
        assert_eq!(ends(&shows, &[look(false), look(true)]), [None, Some(false)]);
        // nobody could read it before: it may have been there
        assert_eq!(ends(&shows, &[Look { read: false, ..look(false) }, look(true)]), [None, Some(true)]);
        assert_eq!(ends(&gone, &[look(true), look(false), look(false), look(false)]), [None, None, None, Some(false)]);
        assert_eq!(ends(&gone, &[look(false), look(false), look(false)]), [None, None, Some(true)]);
        // not found is not gone, while more texts are there than were read
        let part = || Look { whole: false, ..look(false) };
        assert_eq!(ends(&gone, &[look(true), part(), part(), part(), part()]), [None; 5]);
    }

    #[test]
    fn a_screen_stands_still_when_nothing_changes_and_nothing_loads() {
        let start = Instant::now();
        let mut watch = Watch::default();
        let mut at = |ms: u64, content: u64, loading: bool| {
            watch.over(&Until::Still, &Look { content, loading, ..look(false) }, start + Duration::from_millis(ms)).is_some()
        };
        assert!(!at(0, 1, true) && !at(800, 1, true), "still, and loading");
        assert!(!at(900, 1, false) && !at(1500, 2, false) && !at(2100, 2, false), "it changed at 1.5 s");
        assert!(at(2200, 2, false));
    }
}
