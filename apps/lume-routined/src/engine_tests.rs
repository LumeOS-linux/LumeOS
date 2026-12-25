// SPDX-License-Identifier: GPL-3.0-only
//! The engine against a fake compositor: the «ready when» of step 1
//! (in and out 20 times always gives back; a crash in the middle gives back;
//! a change by hand wins; already gray stays gray) and the contract's rules.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use lume_routines::routine::{Routine, Routines};
use serde_json::{Value, json};

use super::*;

#[derive(Default)]
struct Fake {
    values: HashMap<Key, Value>,
    writes: Vec<(Key, Value)>,
    /// Reads fail while this is on (the compositor not there).
    blind: bool,
    /// The next write is done, but its answer is lost, and nothing reads until `blind` is off.
    lost: bool,
    /// Writes are refused and change nothing.
    stuck: bool,
    /// The steps a brightness has.
    step: Option<u64>,
    /// The sound output in use; "speakers" when empty.
    sink: String,
    /// These do not answer.
    dead: Vec<Key>,
    /// Every read, in order.
    reads: Vec<Key>,
    displays: Vec<String>,
}

impl Fake {
    fn with_filter(f: &str) -> Self {
        let mut x = Fake { displays: vec!["internal".into(), "bus-4".into()], ..Default::default() };
        x.values.insert(Key::of(FILTER), json!(f));
        x.values.insert(Key::by(VOLUME, "speakers"), json!(70));
        x.values.insert(Key::by(VOLUME, "headphones"), json!(25));
        x.values.insert(Key::by(BRIGHTNESS, "internal"), json!(80));
        x.values.insert(Key::by(BRIGHTNESS, "bus-4"), json!(60));
        x
    }
    fn filter(&self) -> &str {
        self.values[&Key::of(FILTER)].as_str().unwrap()
    }
}

impl Hands for Fake {
    fn read(&mut self, key: &Key) -> Result<Value, String> {
        self.reads.push(key.clone());
        if self.blind || self.dead.contains(key) {
            return Err("no compositor".into());
        }
        self.values.get(key).cloned().ok_or_else(|| "none".into())
    }
    fn write(&mut self, key: &Key, value: &Value) -> Result<Value, String> {
        if self.blind || self.stuck || self.dead.contains(key) {
            return Err("no compositor".into());
        }
        let there = match self.step.filter(|_| key.resource == BRIGHTNESS) {
            Some(s) => json!(value.as_u64().unwrap().div_ceil(s) * s),
            None => value.clone(),
        };
        self.values.insert(key.clone(), there.clone());
        self.writes.push((key.clone(), there.clone()));
        if std::mem::take(&mut self.lost) {
            self.blind = true;
            return Err("the answer was lost".into());
        }
        Ok(there)
    }
    fn sink(&mut self) -> Result<String, String> {
        Ok(if self.sink.is_empty() { "speakers".into() } else { self.sink.clone() })
    }
    fn displays(&mut self) -> Vec<String> {
        self.displays.clone()
    }
}

/// The disk: what survives the engine.
#[derive(Default, Clone)]
struct Disk {
    owed: Owed,
    routines: Option<Routines>,
    records: Vec<Record>,
    /// Every owed.json written, in order.
    owed_writes: Vec<Owed>,
    /// Nothing more is written.
    full: bool,
}

impl Store for Disk {
    fn save_owed(&mut self, owed: &Owed) -> std::io::Result<()> {
        if self.full {
            return Err(std::io::Error::other("full"));
        }
        self.owed = owed.clone();
        self.owed_writes.push(owed.clone());
        Ok(())
    }
    fn save_routines(&mut self, r: &Routines) -> std::io::Result<()> {
        if self.full {
            return Err(std::io::Error::other("full"));
        }
        self.routines = Some(r.clone());
        Ok(())
    }
    fn record(&mut self, r: &Record) {
        self.records.push(r.clone());
    }
}

fn youtube() -> Routine {
    let rs: Routines = serde_json::from_str(include_str!("../../../crates/lume-routines/tests/contrato/routines.json")).unwrap();
    rs.routines[0].clone()
}

fn list(rs: Vec<Routine>) -> Routines {
    Routines { v: 1, paused: false, routines: rs }
}

const YT: &str = "Lofi beats - YouTube — Mozilla Firefox";

fn yt() -> Option<Front> {
    Some(Front { window: "w1".into(), app_id: "firefox".into(), title: YT.into() })
}

fn term() -> Option<Front> {
    Some(Front { window: "w2".into(), app_id: "com.lumeos.term".into(), title: "zsh".into() })
}

struct T {
    e: Engine<Fake, Disk>,
    now: Now,
}

impl T {
    fn new(hands: Fake, rs: Vec<Routine>) -> Self {
        Self::with(hands, Disk::default(), Some(list(rs)))
    }
    fn with(hands: Fake, disk: Disk, rs: Option<Routines>) -> Self {
        let now = Now { at: Instant::now(), ms: 1_798_145_400_000 };
        let owed = disk.owed.clone();
        let e = Engine::new(hands, disk, rs, owed, now);
        Self { e, now }
    }
    fn go(&mut self, d: Duration) {
        let end = self.now.later(d);
        while let Some(due) = self.e.next_due().filter(|t| *t <= end.at) {
            let step = due.max(self.now.at) - self.now.at;
            self.now = self.now.later(step);
            self.e.tick(self.now);
        }
        self.now = end;
        self.e.tick(self.now);
    }
    fn front(&mut self, f: Option<Front>) {
        self.e.front(self.now, f, false);
    }
    fn filter(&mut self) -> String {
        self.e.hands().filter().to_string()
    }
    fn asks(&mut self) -> Vec<AskKey> {
        self.e.take_out().into_iter().filter_map(|o| if let Out::Ask { key, .. } = o { Some(key) } else { None }).collect()
    }
    fn outs(&mut self) -> Vec<Out> {
        self.e.take_out()
    }
}

const S: Duration = Duration::from_secs(1);

#[test]
fn in_and_out_twenty_times_always_gives_back() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S); // the old debts are looked at first
    for i in 0..20 {
        t.front(yt());
        assert_eq!(t.filter(), "greyscale", "round {i}: gray in front");
        assert_eq!(t.e.owed().owed.len(), 1, "round {i}: owed while gray");
        t.front(term());
        assert_eq!(t.filter(), "greyscale", "round {i}: still gray inside end.after");
        t.go(Duration::from_millis(1100));
        assert_eq!(t.filter(), "none", "round {i}: given back");
        assert!(t.e.owed().owed.is_empty(), "round {i}: nothing owed");
        assert!(t.e.store().owed.owed.is_empty(), "round {i}: nothing owed on disk");
        t.go(Duration::from_secs(14)); // under 6 starts a minute
    }
}

#[test]
fn back_before_end_after_the_count_starts_over_and_nothing_flickers() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    let writes = t.e.hands().writes.len();
    t.front(term());
    t.go(Duration::from_millis(500));
    t.front(yt());
    t.go(Duration::from_secs(3));
    assert_eq!(t.filter(), "greyscale");
    assert_eq!(t.e.hands().writes.len(), writes, "no write between");
}

#[test]
fn the_debt_is_on_disk_before_the_change_and_a_crash_gives_back_on_start() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    assert_eq!(t.filter(), "greyscale");
    let disk = t.e.store().clone();
    assert_eq!(disk.owed.owed[0].before, json!("none"));
    assert_eq!(disk.owed.owed[0].set, json!("greyscale"));
    // The engine dies here. lume-comp keeps the gray in its config.
    let mut hands = Fake::with_filter("greyscale");
    hands.writes.clear();
    let mut t2 = T::with(hands, disk, Some(list(vec![youtube()])));
    assert_eq!(t2.filter(), "none", "paid on start, before any trigger");
    assert!(t2.e.store().owed.owed.is_empty());
}

#[test]
fn the_compositor_late_on_start_the_debts_are_paid_before_any_trigger() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    let disk = t.e.store().clone();
    let mut hands = Fake::with_filter("greyscale");
    hands.blind = true;
    let mut t2 = T::with(hands, disk, Some(list(vec![youtube()])));
    t2.front(term());
    t2.go(S);
    assert_eq!(t2.e.store().owed.owed.len(), 1, "still owed");
    t2.e.hands().blind = false;
    t2.go(RETRY);
    assert_eq!(t2.filter(), "none");
    assert!(t2.e.store().owed.owed.is_empty());
}

#[test]
fn a_change_by_hand_wins_and_the_routine_does_not_insist_until_it_starts_again() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    t.e.hands().values.insert(Key::of(FILTER), json!("none")); // he turns it off
    let writes = t.e.hands().writes.len();
    t.front(term());
    t.go(Duration::from_secs(2));
    assert_eq!(t.filter(), "none");
    assert_eq!(t.e.hands().writes.len(), writes, "nothing written over his change");
    assert!(t.e.owed().owed.is_empty());
    assert!(t.e.store().records.iter().any(|r| r.what == "kept"));

    // He turns gray on himself while it runs: it stays at the end.
    t.go(Duration::from_secs(400));
    t.front(yt());
    t.e.hands().values.insert(Key::of(FILTER), json!("deuteranopia"));
    t.front(term());
    t.go(Duration::from_secs(2));
    assert_eq!(t.filter(), "deuteranopia");
}

#[test]
fn already_gray_stays_gray_and_is_not_owed() {
    let mut t = T::new(Fake::with_filter("greyscale"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    assert!(t.e.owed().owed.is_empty(), "not owed");
    t.front(term());
    t.go(Duration::from_secs(2));
    assert_eq!(t.filter(), "greyscale");
    assert!(t.e.hands().writes.is_empty(), "never written");
}

#[test]
fn a_colour_blindness_filter_is_never_swapped() {
    let mut t = T::new(Fake::with_filter("protanopia"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    assert_eq!(t.filter(), "protanopia");
    assert!(t.e.hands().writes.is_empty());
    let state = t.e.state(t.now, 1, 1);
    assert_eq!(state["routines"][0]["error"], "in_use");
}

#[test]
fn the_question_comes_once_and_again_only_after_five_minutes_out() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.outs();
    t.front(yt());
    assert_eq!(t.asks().len(), 1, "asked on start");
    t.front(term());
    t.go(Duration::from_secs(60));
    t.front(yt());
    assert!(t.asks().is_empty(), "out for a minute: not asked");
    assert_eq!(t.filter(), "greyscale", "but gray always");
    t.front(term());
    t.go(Duration::from_secs(301));
    t.front(yt());
    assert_eq!(t.asks().len(), 1, "out for over five minutes: asked");
}

#[test]
fn five_minutes_waits_then_asks_again_and_leaving_drops_the_wait_and_the_question() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.outs();
    t.front(yt());
    let k = t.asks()[0];
    t.e.answered(t.now, k, 1); // «5 minutes»
    t.go(Duration::from_secs(299));
    assert!(t.asks().is_empty());
    t.go(Duration::from_secs(2));
    let again = t.asks();
    assert_eq!(again.len(), 1, "asked again after the wait");
    t.front(term());
    t.go(Duration::from_secs(2));
    assert!(t.outs().contains(&Out::CloseAsk { key: again[0] }), "leaving closes the question");
    assert_eq!(t.filter(), "none");
}

#[test]
fn nothing_leave_minimizes_the_window() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.outs();
    t.front(yt());
    let k = t.asks()[0];
    t.e.answered(t.now, k, 2);
    assert!(t.outs().contains(&Out::Minimize { window: "w1".into() }));
}

#[test]
fn the_lock_counts_as_leaving_and_does_not_ask() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.e.front(t.now, yt(), true);
    assert!(t.asks().is_empty());
    assert_eq!(t.filter(), "none");
    t.e.front(t.now, yt(), false);
    assert_eq!(t.filter(), "greyscale");
    t.e.front(t.now, yt(), true);
    t.go(Duration::from_secs(2));
    assert_eq!(t.filter(), "none", "locked: given back");
}

#[test]
fn the_one_higher_in_the_list_wins_and_the_value_from_before_comes_back() {
    let mk = |id: &str, app: &str, level: u64| {
        let mut r = youtube();
        r.id = id.into();
        r.when.params.insert("app".into(), json!({"kind": "app", "app_id": app, "name": app}));
        r.steps = vec![lume_routines::routine::Step::new("sound.volume", json!({"level": level}))];
        r.end.after_ms = Some(0);
        r
    };
    // Both on firefox: «a» is above «b».
    let mut t = T::new(Fake::with_filter("none"), vec![mk("a", "firefox", 20), mk("b", "firefox", 50)]);
    t.go(S);
    t.front(yt());
    assert_eq!(t.e.hands().values[&Key::by(VOLUME, "speakers")], json!(20), "the one above wins");
    t.e.set(t.now, "a", false).unwrap();
    assert_eq!(t.e.hands().values[&Key::by(VOLUME, "speakers")], json!(50), "then the one below");
    t.front(term());
    assert_eq!(t.e.hands().values[&Key::by(VOLUME, "speakers")], json!(70), "and the value from before the first");
    assert!(t.e.owed().owed.is_empty());
}

#[test]
fn brightness_all_is_one_debt_per_display() {
    let mut r = youtube();
    r.steps = vec![lume_routines::routine::Step::new("screen.brightness", json!({"level": 30}))];
    let mut t = T::new(Fake::with_filter("none"), vec![r]);
    t.go(S);
    t.front(yt());
    assert_eq!(t.e.owed().owed.len(), 2);
    t.front(term());
    t.go(Duration::from_secs(2));
    assert_eq!(t.e.hands().values[&Key::by(BRIGHTNESS, "internal")], json!(80));
    assert_eq!(t.e.hands().values[&Key::by(BRIGHTNESS, "bus-4")], json!(60));
}

#[test]
fn more_than_six_starts_a_minute_stops_with_loop_and_gives_back() {
    let mut r = youtube();
    r.end.after_ms = Some(0);
    let mut t = T::new(Fake::with_filter("none"), vec![r]);
    t.go(S);
    for _ in 0..7 {
        t.front(yt());
        t.front(term());
        t.go(S);
    }
    t.front(yt());
    assert_eq!(t.filter(), "none");
    assert_eq!(t.e.state(t.now, 1, 1)["routines"][0]["error"], "loop");
    t.e.resume(t.now).unwrap();
    assert_eq!(t.filter(), "greyscale", "resume clears it");
}

#[test]
fn stop_all_gives_everything_back_and_pauses() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    t.e.stop_all(t.now).unwrap();
    assert_eq!(t.filter(), "none");
    assert!(t.e.store().routines.as_ref().unwrap().paused);
    t.front(term());
    t.front(yt());
    assert_eq!(t.filter(), "none", "paused");
    t.e.resume(t.now).unwrap();
    assert_eq!(t.filter(), "greyscale");
}

#[test]
fn stop_gives_back_and_waits_for_the_trigger_to_start_again() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    t.e.stop(t.now, "r-7f3a90c2").unwrap();
    assert_eq!(t.filter(), "none");
    t.front(yt());
    assert_eq!(t.filter(), "none", "still in front: held");
    t.front(term());
    t.front(yt());
    assert_eq!(t.filter(), "greyscale", "started again");
}

#[test]
fn an_unreadable_file_runs_nothing_and_refuses_changes() {
    let mut t = T::with(Fake::with_filter("none"), Disk::default(), None);
    t.go(S);
    t.front(yt());
    assert_eq!(t.filter(), "none");
    assert_eq!(t.e.stop_all(t.now).unwrap_err().code, "not_ready");
    assert!(t.e.store().routines.is_none(), "never written over");
}

#[test]
fn save_new_then_stale() {
    let mut t = T::new(Fake::with_filter("none"), vec![]);
    t.go(S);
    let mut r = youtube();
    r.id = String::new();
    let saved = t.e.save(t.now, r, 0).unwrap();
    assert!(saved.id.starts_with("r-") && saved.id.len() == 10);
    assert_eq!(saved.rev, 1);
    let again = t.e.save(t.now, saved.clone(), 1).unwrap();
    assert_eq!(again.rev, 2);
    assert_eq!(t.e.save(t.now, saved.clone(), 1).unwrap_err().code, "stale");
    let mut bad = again.clone();
    bad.steps[1].params.insert("on".into(), json!(3));
    let err = t.e.save(t.now, bad, 2).unwrap_err();
    assert_eq!((err.code, err.at.as_deref()), ("invalid", Some("do[1].params.on")));
}

#[test]
fn try_runs_five_seconds_and_gives_back() {
    let mut t = T::new(Fake::with_filter("none"), vec![]);
    t.go(S);
    let id = t.e.try_it(t.now, youtube()).unwrap();
    assert_eq!(t.filter(), "greyscale");
    t.go(TRY_FOR + S);
    assert_eq!(t.filter(), "none");
    let _ = id;
    let id = t.e.try_it(t.now, youtube()).unwrap();
    t.e.untry(t.now, &id); // the connection closed
    assert_eq!(t.filter(), "none");
}

#[test]
fn the_history_keeps_no_title_name_or_question() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    t.front(term());
    t.go(Duration::from_secs(2));
    let all = serde_json::to_string(&t.e.store().records).unwrap();
    for secret in ["Lofi", "YouTube", "Why are you", "Work video", "purpose"] {
        assert!(!all.contains(secret), "{secret} in the history");
    }
    assert!(t.e.store().records.iter().any(|r| r.what == "back"));
}

// ---- a gray must never be left behind ----

fn on_firefox(id: &str, step: &str, params: Value) -> Routine {
    let mut r = youtube();
    r.id = id.into();
    r.when.params.insert("app".into(), json!({"kind": "app", "app_id": "firefox", "name": "Firefox"}));
    r.steps = vec![lume_routines::routine::Step::new(step, params)];
    r.end.after_ms = Some(0);
    r
}

#[test]
fn a_gray_whose_answer_was_lost_is_still_owed_and_goes_back() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.e.hands().lost = true;
    t.front(yt());
    assert_eq!(t.filter(), "greyscale", "it was done");
    assert_eq!(t.e.store().owed.owed.len(), 1, "owed on disk though the write said it failed");
    t.e.hands().blind = false;
    t.go(RETRY + S);
    assert_eq!(t.filter(), "none", "given back");
    assert!(t.e.store().owed.owed.is_empty());
}

#[test]
fn a_write_that_did_nothing_is_not_owed() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.e.hands().stuck = true;
    t.front(yt());
    assert_eq!(t.filter(), "none");
    assert!(t.e.store().owed.owed.is_empty());
    assert_eq!(t.e.state(t.now, 1, 1)["routines"][0]["error"], "failed");
}

#[test]
fn a_debt_that_cannot_be_written_changes_nothing() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.e.store().full = true;
    t.front(yt());
    assert_eq!(t.filter(), "none", "no gray without a debt on disk");
    assert!(t.e.hands().writes.is_empty());
}

#[test]
fn a_crash_between_two_routines_values_gives_back_from_any_point() {
    let gray = on_firefox("gray", "screen.gray", json!({"on": true}));
    let clear = on_firefox("clear", "screen.gray", json!({"on": false}));
    let mut t = T::new(Fake::with_filter("none"), vec![gray.clone()]);
    t.go(S);
    t.front(yt());
    // A new one, moved above it, wants no filter: the gray is replaced.
    let new = t.e.save(t.now, Routine { id: String::new(), ..clear }, 0).unwrap();
    t.e.move_to(t.now, &new.id, 0).unwrap();
    assert_eq!(t.filter(), "none");
    let writes = t.e.store().owed_writes.clone();
    assert!(writes.iter().any(|o| o.owed.iter().any(|d| d.was == Some(json!("greyscale")))), "the old value is on disk before the change");
    assert!(t.e.owed().owed.iter().all(|d| d.was.is_none()), "and forgotten once it is done");
    // Down after each write of owed.json, with the gray on.
    for owed in writes.into_iter().filter(|o| o.owed.iter().any(|d| d.was.is_some())) {
        let disk = Disk { owed, ..Disk::default() };
        let mut t2 = T::with(Fake::with_filter("greyscale"), disk, Some(list(vec![])));
        assert_eq!(t2.filter(), "none");
        assert!(t2.e.store().owed.owed.is_empty());
    }
}

#[test]
fn a_replacement_that_fails_leaves_the_first_ones_debt_and_it_is_paid() {
    let mut r = youtube();
    r.end.after_ms = Some(0);
    r.steps = vec![
        lume_routines::routine::Step::new("screen.gray", json!({"on": true})),
        lume_routines::routine::Step::new("screen.gray", json!({"on": false})),
    ];
    let mut t = T::new(Fake::with_filter("none"), vec![]);
    t.go(S);
    t.front(yt());
    // The first step goes, the second does not.
    r.id = String::new();
    let only = Routine { steps: r.steps[..1].to_vec(), ..r.clone() };
    let saved = t.e.save(t.now, only, 0).unwrap();
    assert_eq!(t.filter(), "greyscale");
    t.e.hands().stuck = true;
    let step = r.steps[1].clone();
    t.e.act(t.now, &saved.id, &step);
    assert_eq!(t.filter(), "greyscale", "stuck");
    assert_eq!(t.e.owed().owed.len(), 1, "still owed");
    t.e.hands().stuck = false;
    t.go(RETRY + S);
    assert_eq!(t.filter(), "none", "nobody holds it: given back");
    assert!(t.e.owed().owed.is_empty());
}

#[test]
fn keeping_at_the_end_is_only_for_an_end_by_itself() {
    let mut r = youtube();
    r.end.restore = false;
    let run = || {
        let mut t = T::new(Fake::with_filter("none"), vec![r.clone()]);
        t.go(S);
        t.front(yt());
        assert_eq!(t.filter(), "greyscale");
        t
    };
    let mut t = run();
    t.front(term());
    t.go(Duration::from_secs(2));
    assert_eq!((t.filter().as_str(), t.e.owed().owed.len()), ("greyscale", 0), "kept, as he asked");

    let mut t = run();
    t.e.set(t.now, &r.id, false).unwrap();
    assert_eq!(t.filter(), "none", "turned off");
    let mut t = run();
    t.e.stop_all(t.now).unwrap();
    assert_eq!(t.filter(), "none", "stop all");
    let mut t = run();
    t.e.delete(t.now, &r.id, r.rev).unwrap();
    assert_eq!(t.filter(), "none", "deleted");
    let mut t = run();
    t.e.quit(t.now);
    assert_eq!(t.filter(), "none", "on leaving");

    let mut t = T::new(Fake::with_filter("none"), vec![]);
    t.go(S);
    t.e.try_it(t.now, r.clone()).unwrap();
    assert_eq!(t.filter(), "greyscale");
    t.go(TRY_FOR + S);
    assert_eq!(t.filter(), "none", "a try always gives back");
}

#[test]
fn a_brightness_that_lands_near_what_was_asked_still_goes_back() {
    let r = on_firefox("dim", "screen.brightness", json!({"display": "internal", "level": 30}));
    let mut hands = Fake::with_filter("none");
    hands.step = Some(16);
    let mut t = T::new(hands, vec![r]);
    t.go(S);
    let k = Key::by(BRIGHTNESS, "internal");
    t.front(yt());
    assert_eq!(t.e.hands().values[&k], json!(32));
    t.front(term());
    assert_eq!(t.e.hands().values[&k], json!(80));
    assert!(t.e.owed().owed.is_empty());
}

#[test]
fn a_new_order_in_the_file_changes_who_wins() {
    let a = on_firefox("a", "sound.volume", json!({"level": 20}));
    let b = on_firefox("b", "sound.volume", json!({"level": 50}));
    let mut t = T::new(Fake::with_filter("none"), vec![a.clone(), b.clone()]);
    t.go(S);
    t.front(yt());
    assert_eq!(t.e.hands().values[&Key::by(VOLUME, "speakers")], json!(20));
    t.e.reload(t.now, Some(list(vec![b, a])));
    assert_eq!(t.e.hands().values[&Key::by(VOLUME, "speakers")], json!(50));
    t.front(term());
    assert_eq!(t.e.hands().values[&Key::by(VOLUME, "speakers")], json!(70), "the value from before both");
}

/// The gray last: neither the order of the steps nor of the names puts it first.
fn volume_brightness_and_gray() -> Routine {
    let mut r = on_firefox("all", "sound.volume", json!({"level": 20}));
    r.steps.push(lume_routines::routine::Step::new("screen.brightness", json!({"display": "internal", "level": 30})));
    r.steps.push(lume_routines::routine::Step::new("screen.gray", json!({"on": true})));
    r
}

#[test]
fn a_sound_that_does_not_answer_does_not_hold_the_gray() {
    let sound = Key::by(VOLUME, "speakers");
    let light = Key::by(BRIGHTNESS, "internal");
    let gray = || {
        let mut t = T::new(Fake::with_filter("none"), vec![volume_brightness_and_gray()]);
        t.go(S);
        t.front(yt());
        assert_eq!((t.filter().as_str(), t.e.owed().owed.len()), ("greyscale", 3));
        t.e.hands().dead.extend([sound.clone(), light.clone()]);
        t.e.hands().reads.clear();
        t
    };
    // Leaving the app, leaving the session, and paying on start: the filter first of all.
    let mut left = gray();
    left.front(term());
    let mut quit = gray();
    quit.e.quit(quit.now);
    let disk = gray().e.store().clone();
    assert_eq!(disk.owed.owed[0].resource, VOLUME, "the volume was owed first");
    let mut hands = Fake::with_filter("greyscale");
    hands.dead.extend([sound.clone(), light.clone()]);
    let paid = T::with(hands, disk, Some(list(vec![])));
    for (what, mut t) in [("left", left), ("quit", quit), ("paid", paid)] {
        assert_eq!(t.filter(), "none", "{what}");
        assert_eq!(t.e.hands().reads[0], Key::of(FILTER), "{what}: the filter before the sound");
        assert_eq!(t.e.store().owed.owed.len(), 2, "{what}: the rest still owed");
        let reads = t.e.hands().reads.clone();
        assert_eq!(reads.iter().filter(|k| **k == sound).count(), 1, "{what}: asked once, not twice");
        t.front(term()); // nothing starts again in the ones that did not see it left
        t.e.hands().dead.clear();
        t.e.hands().values.extend([(sound.clone(), json!(20)), (light.clone(), json!(30))]);
        t.go(RETRY + S);
        assert_eq!(t.e.hands().values[&sound], json!(70), "{what}: once it answers");
        assert_eq!(t.e.hands().values[&light], json!(80), "{what}: once it answers");
        assert!(t.e.store().owed.owed.is_empty(), "{what}");
    }
}

#[test]
fn what_stays_away_is_tried_less_and_less_but_the_filter_always() {
    let mut t = T::new(Fake::with_filter("none"), vec![volume_brightness_and_gray()]);
    t.go(S);
    t.front(yt());
    t.e.hands().dead.extend([Key::of(FILTER), Key::by(VOLUME, "speakers")]);
    t.front(term());
    t.e.hands().reads.clear();
    t.go(Duration::from_secs(1000));
    let of = |t: &mut T, r: &str| t.e.hands().reads.iter().filter(|k| k.resource == r).count();
    assert_eq!(of(&mut t, FILTER), 200, "every 5 s");
    assert!((6..=9).contains(&of(&mut t, VOLUME)), "5, 10, 20… 300 s: {}", of(&mut t, VOLUME));
}

#[test]
fn the_volume_goes_back_to_the_output_it_was_changed_on() {
    let r = on_firefox("quiet", "sound.volume", json!({"level": 20}));
    let (speakers, headphones) = (Key::by(VOLUME, "speakers"), Key::by(VOLUME, "headphones"));
    // The headphones at another level, and at the routine's by chance.
    for at in [25, 20] {
        let mut hands = Fake::with_filter("none");
        hands.values.insert(headphones.clone(), json!(at));
        let mut t = T::new(hands, vec![r.clone()]);
        t.go(S);
        t.front(yt());
        assert_eq!(t.e.hands().values[&speakers], json!(20));
        t.e.hands().sink = "headphones".into(); // he plugs them in
        t.front(term());
        assert_eq!(t.e.hands().values[&speakers], json!(70), "the speakers as before");
        assert_eq!(t.e.hands().values[&headphones], json!(at), "the headphones untouched");
        assert!(t.e.owed().owed.is_empty());
    }
}

#[test]
fn after_the_session_falls_only_the_gray_that_is_owed_goes() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    t.front(yt());
    let disk = t.e.store().clone();
    // The session falls with the compositor: `pay` reaches nobody and the debt stays.
    let mut hands = Fake::with_filter("greyscale");
    hands.blind = true;
    let pay = T::with(hands, disk, Some(Routines::default()));
    assert_eq!(pay.e.owed().owed.len(), 1);
    let disk = Disk { owed: pay.e.owed().clone(), ..Disk::default() };
    // The next session comes up gray, from lume-comp's config.
    let mut next = T::with(Fake::with_filter("greyscale"), disk, Some(list(vec![youtube()])));
    assert_eq!(next.filter(), "none");
    assert!(next.e.store().owed.owed.is_empty());
    // A gray he put himself is not owed, and stays from a session to the next.
    let mut his = T::with(Fake::with_filter("greyscale"), Disk::default(), Some(list(vec![youtube()])));
    his.go(Duration::from_secs(60));
    assert_eq!(his.filter(), "greyscale");
    assert!(his.e.hands().writes.is_empty());
}

#[test]
fn nothing_starts_while_leaving_or_with_a_broken_file() {
    // The first payment waits for the compositor, with the app already in front.
    let waiting = || {
        let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
        t.go(S);
        t.front(yt());
        let disk = Disk { owed: t.e.owed().clone(), ..Disk::default() };
        let mut hands = Fake::with_filter("greyscale");
        hands.blind = true;
        let mut t = T::with(hands, disk, Some(list(vec![youtube()])));
        t.front(yt());
        t.e.hands().blind = false;
        t
    };
    let mut t = waiting();
    t.e.quit(t.now);
    assert_eq!(t.filter(), "none");
    let mut t = waiting();
    t.e.reload(t.now, None);
    assert_eq!(t.filter(), "none");
    assert!(t.asks().is_empty());
}

#[test]
fn leaving_the_app_in_a_try_minimizes_nothing() {
    let mut t = T::new(Fake::with_filter("none"), vec![]);
    t.go(S);
    t.front(yt());
    t.e.try_it(t.now, youtube()).unwrap();
    let k = t.asks()[0];
    t.e.answered(t.now, k, 2);
    assert!(!t.outs().iter().any(|o| matches!(o, Out::Minimize { .. })));
}

#[test]
fn what_could_not_be_saved_is_not_kept_nor_told() {
    let mut t = T::new(Fake::with_filter("none"), vec![youtube()]);
    t.go(S);
    let had = t.e.routines().clone();
    t.outs();
    t.e.store().full = true;
    let new = Routine { id: String::new(), ..youtube() };
    assert_eq!(t.e.save(t.now, new.clone(), 0).unwrap_err().code, "failed");
    assert_eq!(t.e.set(t.now, "r-7f3a90c2", false).unwrap_err().code, "failed");
    assert_eq!(t.e.delete(t.now, "r-7f3a90c2", had.routines[0].rev).unwrap_err().code, "failed");
    assert_eq!(t.e.routines(), &had, "as the file has it");
    assert!(!t.outs().contains(&Out::Routines), "nobody is told of a change");
    t.e.store().full = false;
    t.e.save(t.now, new, 0).unwrap();
    assert_eq!(t.e.routines().routines.len(), 2, "tried again: one, not two");
    assert!(t.outs().contains(&Out::Routines));

    // Stop All stops, saved or not.
    t.front(yt());
    assert_eq!(t.filter(), "greyscale");
    t.e.store().full = true;
    assert_eq!(t.e.stop_all(t.now).unwrap_err().code, "failed");
    t.front(yt());
    assert_eq!(t.filter(), "none");
}

#[test]
fn a_new_one_saved_twice_with_its_id_is_one() {
    let mut t = T::new(Fake::with_filter("none"), vec![]);
    t.go(S);
    let new = Routine { id: "r-0a1b2c3d".into(), ..youtube() };
    let saved = t.e.save(t.now, new.clone(), 0).unwrap();
    assert_eq!((saved.id.as_str(), saved.rev), ("r-0a1b2c3d", 1));
    assert_eq!(t.e.save(t.now, new.clone(), 0).unwrap_err().code, "stale", "the answer got lost, sent again");
    assert_eq!(t.e.routines().routines, vec![saved.clone()], "one, as saved");
    assert_eq!(saved, Routine { rev: 1, ..new.clone() }, "nothing adjusted but the rev: the window compares");
    assert_eq!(t.e.save(t.now, new, 1).unwrap().rev, 2, "and it goes on from there");
    // Known by nobody, but not new; and new, but not an id of ours.
    let gone = Routine { id: "r-ffffffff".into(), ..youtube() };
    assert_eq!(t.e.save(t.now, gone, 3).unwrap_err().code, "unknown_routine");
    for bad in ["mine", "r-0A1B2C3D", "r-0a1b2c3"] {
        let r = Routine { id: bad.into(), ..youtube() };
        let e = t.e.save(t.now, r, 0).unwrap_err();
        assert_eq!((e.code, e.at.as_deref()), ("invalid", Some("id")), "{bad}");
    }
    assert_eq!(t.e.routines().routines.len(), 1);
}

/// Every request that could write `routines.json`, with the code it is refused with.
fn ask_all<St: Store>(e: &mut Engine<Fake, St>, now: Now, id: &str) -> Vec<(&'static str, Option<&'static str>)> {
    let code = |r: Result<(), Refusal>| r.err().map(|e| e.code);
    let of = |id: &str| Routine { id: id.into(), ..youtube() };
    vec![
        ("save, new, no id", code(e.save(now, of(""), 0).map(|_| ()))),
        ("save, new, its id", code(e.save(now, of("r-0a1b2c3d"), 0).map(|_| ()))),
        ("save", code(e.save(now, of(id), youtube().rev).map(|_| ()))),
        ("delete", code(e.delete(now, id, youtube().rev))),
        ("move", code(e.move_to(now, id, 0))),
        ("set on", code(e.set(now, id, true))),
        ("set off", code(e.set(now, id, false))),
        ("resume", code(e.resume(now))),
        ("stop_all", code(e.stop_all(now))),
    ]
}

#[test]
fn an_unreadable_file_is_never_written_over_by_any_request() {
    use crate::store::{FileStore, Paths, load_routines};
    let id = youtube().id;
    let dir = std::env::temp_dir().join(format!("lume-routined-test-broken-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths = Paths::under(&dir);
    let good = serde_json::to_vec(&list(vec![youtube()])).unwrap();
    std::fs::create_dir_all(paths.routines.parent().unwrap()).unwrap();
    let now = Now { at: Instant::now(), ms: 1_798_145_400_000 };
    let owed = || Owed { v: 1, owed: Vec::new() };
    for broken in [&b"{ \"v\": 1, \"routines\": [ not json"[..], &b""[..], &br#"{"v":2,"routines":[]}"#[..]] {
        let same = |what: &str| assert_eq!(std::fs::read(&paths.routines).unwrap(), broken, "{what}");

        // Broken before it starts.
        std::fs::write(&paths.routines, broken).unwrap();
        let store = FileStore { paths: paths.clone() };
        let mut e = Engine::new(Fake::with_filter("none"), store, load_routines(&paths.routines), owed(), now);
        for (what, code) in ask_all(&mut e, now, &id) {
            assert_eq!(code, Some("not_ready"), "{what}");
            same(what);
        }
        assert_eq!(e.stop(now, &id).unwrap_err().code, "unknown_routine");
        e.quit(now);
        same("on leaving");

        // Broken while it runs, with the gray on, and told.
        std::fs::write(&paths.routines, &good).unwrap();
        let store = FileStore { paths: paths.clone() };
        let mut e = Engine::new(Fake::with_filter("none"), store, load_routines(&paths.routines), owed(), now);
        e.front(now, yt(), false);
        assert_eq!(e.hands().filter(), "greyscale");
        std::fs::write(&paths.routines, broken).unwrap();
        e.reload(now, load_routines(&paths.routines));
        assert_eq!(e.hands().filter(), "none", "given back");
        for (what, code) in ask_all(&mut e, now, &id) {
            assert_eq!(code, Some("not_ready"), "{what}, once told");
            same(what);
        }
        let _ = e.stop(now, &id);
        e.quit(now);
        same("on leaving, once told");

        // Broken a moment ago, and a request comes before it is told.
        std::fs::write(&paths.routines, &good).unwrap();
        let store = FileStore { paths: paths.clone() };
        let mut e = Engine::new(Fake::with_filter("none"), store, load_routines(&paths.routines), owed(), now);
        std::fs::write(&paths.routines, broken).unwrap();
        for (what, code) in ask_all(&mut e, now, &id) {
            assert_eq!(code, Some("failed"), "{what}, not told yet");
            same(what);
        }
        e.quit(now);
        same("on leaving, not told yet");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
