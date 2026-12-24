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
    displays: Vec<String>,
}

impl Fake {
    fn with_filter(f: &str) -> Self {
        let mut x = Fake { displays: vec!["internal".into(), "bus-4".into()], ..Default::default() };
        x.values.insert(Key::of(FILTER), json!(f));
        x.values.insert(Key::of(VOLUME), json!(70));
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
        if self.blind {
            return Err("no compositor".into());
        }
        self.values.get(key).cloned().ok_or_else(|| "none".into())
    }
    fn write(&mut self, key: &Key, value: &Value) -> Result<(), String> {
        if self.blind {
            return Err("no compositor".into());
        }
        self.values.insert(key.clone(), value.clone());
        self.writes.push((key.clone(), value.clone()));
        Ok(())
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
    owed_writes: usize,
}

impl Store for Disk {
    fn save_owed(&mut self, owed: &Owed) -> std::io::Result<()> {
        self.owed = owed.clone();
        self.owed_writes += 1;
        Ok(())
    }
    fn save_routines(&mut self, r: &Routines) -> std::io::Result<()> {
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
    assert_eq!(t.e.hands().values[&Key::of(VOLUME)], json!(20), "the one above wins");
    t.e.set(t.now, "a", false).unwrap();
    assert_eq!(t.e.hands().values[&Key::of(VOLUME)], json!(50), "then the one below");
    t.front(term());
    assert_eq!(t.e.hands().values[&Key::of(VOLUME)], json!(70), "and the value from before the first");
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
