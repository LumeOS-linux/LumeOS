// SPDX-License-Identifier: GPL-3.0-only
//! The engine: which routine runs, what it owes, and putting back (CONTRATO, 7).
//!
//! Plain logic over two doors, so the tests run it with a fake compositor:
//! [`Hands`] reads and sets what a routine changes, [`Store`] keeps it on disk.
//! What the outside must do (a question, a window to minimize) comes out of [`Engine::take_out`].
//!
//! The rules that matter most:
//! - Before changing a thing, read it and write the debt to disk; only then change it.
//!   Already as the routine wants: no change, no debt.
//! - At the end, give back only if it is still what we set. A change from outside wipes
//!   the debt, and the routine does not insist until it starts again.
//! - On start, pay every debt before looking at a trigger (lume-comp keeps the filter
//!   in its config, so a gray left behind would outlive a restart).
//! - Two routines on one resource: the one higher in the list wins; the value from before
//!   the first one comes back at the end.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

use lume_routines::catalog::Catalog;
use lume_routines::routine::{AppRef, Routine, Routines, Step};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// More starts than this in [`LOOP_SPAN`]: the routine gives back and rests, see [`REST`].
pub const LOOP_STARTS: usize = 6;
pub const LOOP_SPAN: Duration = Duration::from_secs(60);
/// How long it rests: the first time, the second... and the last of these from then on.
pub const REST: [Duration; 5] =
    [Duration::from_secs(60), Duration::from_secs(120), Duration::from_secs(240), Duration::from_secs(480), Duration::from_secs(600)];
/// This long without having to rest, and the next rest is the first again.
pub const REST_FORGET: Duration = Duration::from_secs(1800);
/// A start this soon after we minimized a window, with no click of his, was our own doing.
/// Nothing but such starts is a real loop: that one stays stopped, with `loop`.
pub const OURS_WITHIN: Duration = Duration::from_secs(2);
/// How long `try` runs.
pub const TRY_FOR: Duration = Duration::from_secs(5);
/// A read or a give-back that failed is tried again after this. The filter always; the
/// rest twice as long each time, up to [`RETRY_MAX`] (a display turned off may stay so).
pub const RETRY: Duration = Duration::from_secs(5);
pub const RETRY_MAX: Duration = Duration::from_secs(300);
/// On start the triggers wait for the debts this long at most.
pub const PAY_FIRST_FOR: Duration = Duration::from_secs(10);

/// What is changed: a resource of the catalog, split by `resource_by` (one brightness per display).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Key {
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

impl Key {
    pub fn of(resource: &str) -> Self {
        Self { resource: resource.into(), by: None }
    }
    /// The order things are given back: the filter before what runs a command, that may
    /// take its whole limit.
    fn turn(&self) -> bool {
        self.resource != FILTER
    }
    pub fn by(resource: &str, by: &str) -> Self {
        Self { resource: resource.into(), by: Some(by.into()) }
    }
}

pub const FILTER: &str = "screen.filter";
pub const VOLUME: &str = "sound.volume";
pub const BRIGHTNESS: &str = "screen.brightness";
/// The filter's values: what `cosmic_a11y_manager_v1` says, by name.
pub const NO_FILTER: &str = "none";
pub const GRAY: &str = "greyscale";

/// Reads and sets what routines change.
pub trait Hands {
    fn read(&mut self, key: &Key) -> Result<Value, String>;
    /// Sets it and comes back once it is so, with what is there now (a backlight of few
    /// steps lands near what was asked).
    fn write(&mut self, key: &Key, value: &Value) -> Result<Value, String>;
    /// The sound output in use, by its name: what is changed there is given back there.
    fn sink(&mut self) -> Result<String, String>;
    /// The displays `all` means, by the id a brightness takes.
    fn displays(&mut self) -> Vec<String>;
}

/// Keeps the engine's files.
pub trait Store {
    /// `owed.json`, written whole and synced before it returns.
    fn save_owed(&mut self, owed: &Owed) -> std::io::Result<()>;
    fn save_routines(&mut self, routines: &Routines) -> std::io::Result<()>;
    fn record(&mut self, r: &Record);
}

/// `owed.json`: what we must give back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Owed {
    pub v: u32,
    pub owed: Vec<Debt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Debt {
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub action: String,
    pub before: Value,
    pub set: Value,
    /// While one routine's value replaces another's: the one that was there. A crash between
    /// the disk and the change leaves this one on, and it is ours to give back too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Value>,
    pub routine: String,
    pub at_ms: u64,
}

impl Debt {
    fn key(&self) -> Key {
        Key { resource: self.resource.clone(), by: self.by.clone() }
    }

    /// What is there is what a routine set, not a change from outside.
    fn ours(&self, cur: &Value) -> bool {
        same(cur, &self.set) || self.was.as_ref().is_some_and(|w| same(cur, w))
    }
}

/// One line of `history.jsonl`. No name, question, answer or window title.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub at_ms: u64,
    pub routine: String,
    /// `start`, `end`, `set`, `back`, `kept` (his change stays), `fail`, `stop_all`, `resume`,
    /// `rest` (`to`: until when) and `rested` (`why`: what ended it).
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// The time of an input: a monotonic instant for the waits, and the wall clock for the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub at: Instant,
    pub ms: u64,
}

impl Now {
    /// Whether `d` went by since `then`. The wall clock counts too: the other one stands
    /// still while the computer sleeps.
    fn past(self, then: Now, d: Duration) -> bool {
        self.at.saturating_duration_since(then.at) >= d || self.ms.saturating_sub(then.ms) >= d.as_millis() as u64
    }

    pub fn later(self, d: Duration) -> Self {
        Self { at: self.at + d, ms: self.ms + d.as_millis() as u64 }
    }
}

/// The window in front, as the triggers see it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Front {
    pub window: String,
    pub app_id: String,
    pub title: String,
}

/// A question or a notice on screen: the n-th there was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AskKey {
    pub n: u64,
}

/// What the outside must do.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Ask { key: AskKey, routine: String, text: String, answers: Vec<String>, timeout_ms: u64 },
    /// It rests until then, with a button to go on at once ([`Engine::resumed`]).
    Rest { key: AskKey, routine: String, until_ms: u64 },
    /// It is stopped, with `loop`.
    Loop { key: AskKey, routine: String },
    /// Any of the three.
    CloseAsk { key: AskKey },
    Minimize { window: String },
    /// `pc.json` changed.
    State,
    /// `routines.json` changed.
    Routines,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub why: String,
    pub at: Option<String>,
}

impl Refusal {
    fn new(code: &'static str, why: impl Into<String>) -> Self {
        Self { code, why: why.into(), at: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Active,
    /// The trigger is gone; it ends at `until` unless it comes back.
    Leaving { until: Instant },
    /// Given back by `stop`: it waits for the trigger to end before it can start again.
    Held,
}

/// It started too often: until then it does nothing.
#[derive(Debug, Clone, Copy)]
struct Rest {
    since: Now,
    long: Duration,
    /// Its notice: the button there is for this rest alone.
    key: AskKey,
}

impl Rest {
    fn until(&self) -> Now {
        self.since.later(self.long)
    }
}

#[derive(Debug)]
struct Run {
    phase: Phase,
    since_ms: Option<u64>,
    /// Each of the last minute, and whether it was our own doing ([`OURS_WITHIN`]).
    starts: VecDeque<(Instant, bool)>,
    rest: Option<Rest>,
    /// How many rests in a row, and when the last one began.
    rests: usize,
    rested_at: Option<Now>,
    error: Option<&'static str>,
    /// The notice that says `loop`.
    said_loop: Option<AskKey>,
    /// The trigger is on, running or not, and since when.
    here: bool,
    came_at: Option<Instant>,
    /// When the trigger last went away, for `again_after_ms`.
    left_at: Option<Instant>,
    window: Option<String>,
    ask: Option<AskKey>,
    /// The rest of an answer's list, held by its `wait`.
    waits: Vec<(Instant, Vec<Step>)>,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            since_ms: None,
            starts: VecDeque::new(),
            rest: None,
            rests: 0,
            rested_at: None,
            error: None,
            said_loop: None,
            here: false,
            came_at: None,
            left_at: None,
            window: None,
            ask: None,
            waits: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct Claim {
    routine: String,
    /// Lower wins: the place in the list; a `try` is above all.
    rank: i64,
    action: String,
    value: Value,
}

/// A `try`: a routine run for [`TRY_FOR`] without being saved.
struct Trial {
    routine: Routine,
    until: Instant,
}

pub struct Engine<H: Hands, S: Store> {
    hands: H,
    store: S,
    catalog: &'static Catalog,
    routines: Routines,
    /// As `routines.json` has them.
    saved: Routines,
    /// None: `routines.json` could not be read; nothing runs and nothing is written over it.
    readable: bool,
    runs: HashMap<String, Run>,
    trials: BTreeMap<String, Trial>,
    owed: Owed,
    claims: BTreeMap<Key, Vec<Claim>>,
    /// What failed and is tried again: how many times it did, and when.
    late: BTreeMap<Key, (u32, Instant)>,
    /// Until the old debts are paid (or this time passes), no trigger is looked at.
    paying_until: Option<Instant>,
    front: Option<Front>,
    locked: bool,
    asks: u64,
    /// When we last minimized a window with no click of his.
    moved_at: Option<Instant>,
    trial_seq: u64,
    out: Vec<Out>,
}

impl<H: Hands, S: Store> Engine<H, S> {
    /// `routines` None: the file could not be read. `owed`: what the last run left.
    pub fn new(hands: H, store: S, routines: Option<Routines>, owed: Owed, now: Now) -> Self {
        let readable = routines.is_some();
        let mut e = Self {
            hands,
            store,
            catalog: Catalog::get(),
            saved: routines.clone().unwrap_or_default(),
            routines: routines.unwrap_or_default(),
            readable,
            runs: HashMap::new(),
            trials: BTreeMap::new(),
            owed: Owed { v: 1, ..owed },
            claims: BTreeMap::new(),
            late: BTreeMap::new(),
            paying_until: Some(now.at + PAY_FIRST_FOR),
            front: None,
            locked: false,
            asks: 0,
            moved_at: None,
            trial_seq: 0,
            out: Vec::new(),
        };
        e.pay_all(now);
        e
    }

    pub fn hands(&mut self) -> &mut H {
        &mut self.hands
    }

    pub fn store(&mut self) -> &mut S {
        &mut self.store
    }

    pub fn owed(&self) -> &Owed {
        &self.owed
    }

    pub fn routines(&self) -> &Routines {
        &self.routines
    }

    pub fn readable(&self) -> bool {
        self.readable
    }

    /// The name of a routine or of a trial, for the question's card.
    pub fn name_of(&self, id: &str) -> String {
        self.routine(id).map(|r| r.name.clone()).unwrap_or_default()
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    /// The next time [`Engine::tick`] has something to do.
    pub fn next_due(&self) -> Option<Instant> {
        let runs = self.runs.values().flat_map(|r| {
            let leaving = match r.phase {
                Phase::Leaving { until } => Some(until),
                _ => None,
            };
            leaving.into_iter().chain(r.rest.map(|x| x.until().at)).chain(r.waits.iter().map(|(at, _)| *at))
        });
        runs.chain(self.trials.values().map(|t| t.until)).chain(self.late.values().map(|(_, at)| *at)).chain(self.paying_until).min()
    }

    // ---- inputs ----

    /// The window in front changed (None: none, and none was left to count), or the lock.
    pub fn front(&mut self, now: Now, front: Option<Front>, locked: bool) {
        self.front = front;
        self.locked = locked;
        self.look(now);
    }

    pub fn tick(&mut self, now: Now) {
        self.try_again(now);
        if self.paying_until.is_some_and(|t| t <= now.at) {
            self.paying_until = None;
        }
        let due: Vec<String> =
            self.trials.iter().filter(|(_, t)| t.until <= now.at).map(|(id, _)| id.clone()).collect();
        for id in due {
            self.untry(now, &id);
        }
        let ids: Vec<String> = self.runs.keys().cloned().collect();
        for id in ids {
            let Some(run) = self.runs.get_mut(&id) else { continue };
            if let Phase::Leaving { until } = run.phase
                && until <= now.at
            {
                self.finish(now, &id, true);
                continue;
            }
            let (due, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut run.waits).into_iter().partition(|(at, _)| *at <= now.at);
            run.waits = kept;
            for (_, rest) in due {
                self.steps(now, &id, rest, false);
            }
        }
        self.look(now);
    }

    /// He pressed answer `i` of a question.
    pub fn answered(&mut self, now: Now, key: AskKey, i: usize) {
        let Some(id) = self.runs.iter().find(|(_, r)| r.ask == Some(key)).map(|(id, _)| id.clone()) else { return };
        if !self.running(&id) {
            return;
        }
        self.runs.get_mut(&id).unwrap().ask = None;
        let Some(ask) = self.routine(&id).and_then(|r| r.steps.iter().find(|s| s.id == "ask").cloned()) else { return };
        let Some(answer) = ask.answers().into_iter().nth(i) else { return };
        self.steps(now, &id, answer.steps, true);
    }

    /// He pressed the button of a rest's notice. Only of the one there is: pressed late, with
    /// the routine turned off, stopped or in another rest, it does nothing.
    pub fn resumed(&mut self, now: Now, key: AskKey) {
        let Some(id) = self.runs.iter().find(|(_, r)| r.rest.is_some_and(|x| x.key == key)).map(|(id, _)| id.clone()) else { return };
        self.end_rest(now, &id, "resumed");
        self.look(now);
    }

    /// The question was closed, or nobody answered: it goes on as it was.
    pub fn ask_closed(&mut self, key: AskKey) {
        for r in self.runs.values_mut() {
            if r.ask == Some(key) {
                r.ask = None;
            }
        }
    }

    /// Asked to leave in order: give everything back.
    pub fn quit(&mut self, now: Now) {
        self.quit_for(now, "quit");
    }

    fn quit_for(&mut self, now: Now, why: &str) {
        // The filter before any routine's volume or brightness, and each debt tried once:
        // what does not answer takes its whole limit.
        self.claims.remove(&Key::of(FILTER));
        self.pay_all(now);
        let ids: Vec<String> = self.runs.keys().cloned().collect();
        for id in ids {
            if self.running(&id) {
                self.finish(now, &id, false);
            }
            self.release(now, &id, why);
        }
        for id in self.trials.keys().cloned().collect::<Vec<_>>() {
            self.untry(now, &id);
        }
    }

    // ---- commands of the socket (CONTRATO, 8) ----

    pub fn set(&mut self, now: Now, id: &str, on: bool) -> Result<(), Refusal> {
        self.writable()?;
        let r = self.routines.routines.iter_mut().find(|r| r.id == id).ok_or_else(|| Refusal::new("unknown_routine", id))?;
        if r.enabled != on {
            r.enabled = on;
            r.rev += 1;
        }
        if !on && self.running(id) {
            self.finish(now, id, false);
        }
        self.save_routines()?;
        if on {
            // Asked for by hand: no more rest, but the next one is as long as it would have been.
            self.end_rest(now, id, "resumed");
            self.end_loop(id);
        } else {
            self.release(now, id, "off");
        }
        self.look(now);
        Ok(())
    }

    /// Gives back now; it stays on and comes back when its trigger starts again.
    pub fn stop(&mut self, now: Now, id: &str) -> Result<(), Refusal> {
        if self.routine(id).is_none() {
            return Err(Refusal::new("unknown_routine", id));
        }
        if self.running(id) {
            self.finish(now, id, false);
            self.runs.get_mut(id).unwrap().phase = Phase::Held;
            self.out.push(Out::State);
        }
        Ok(())
    }

    pub fn stop_all(&mut self, now: Now) -> Result<(), Refusal> {
        self.writable()?;
        self.routines.paused = true;
        self.quit_for(now, "stop_all");
        self.store.record(&Record::bare(now, "", "stop_all"));
        if let Err(e) = self.save_routines() {
            self.routines.paused = true; // Said as not saved, but stopped all the same.
            return Err(e);
        }
        self.out.push(Out::State);
        Ok(())
    }

    pub fn resume(&mut self, now: Now) -> Result<(), Refusal> {
        self.writable()?;
        self.routines.paused = false;
        for id in self.runs.keys().cloned().collect::<Vec<_>>() {
            self.end_loop(&id);
            let r = self.runs.get_mut(&id).unwrap();
            if r.phase == Phase::Held {
                r.phase = Phase::Idle;
            }
        }
        self.store.record(&Record::bare(now, "", "resume"));
        self.save_routines()?;
        self.look(now);
        Ok(())
    }

    /// Saves a routine. New: `base_rev` 0, with no `id`, or with one the window drew
    /// ([`made_id`]), so the same `save` sent twice is one routine. Gives back the saved one.
    pub fn save(&mut self, now: Now, mut r: Routine, base_rev: u64) -> Result<Routine, Refusal> {
        self.writable()?;
        if let Err(f) = self.catalog.check(&Routine { id: if r.id.is_empty() { "new".into() } else { r.id.clone() }, ..r.clone() })
            && f.code == "invalid"
        {
            return Err(Refusal { code: "invalid", why: f.why, at: Some(f.at) });
        }
        let there = self.routines.routines.iter().any(|x| x.id == r.id);
        if r.id.is_empty() || (!there && base_rev == 0) {
            if !r.id.is_empty() && !made_id(&r.id) {
                return Err(Refusal { at: Some("id".into()), ..Refusal::new("invalid", "a new id is r- and 8 hex digits") });
            }
            if base_rev != 0 {
                return Err(Refusal::new("invalid", "a new routine has base_rev 0"));
            }
            if r.id.is_empty() {
                r.id = self.new_id(now);
            }
            r.rev = 1;
            self.routines.routines.push(r.clone());
        } else {
            let Some(at) = self.routines.routines.iter().position(|x| x.id == r.id) else {
                return Err(Refusal::new("unknown_routine", r.id));
            };
            let had = &self.routines.routines[at];
            if had.rev != base_rev {
                return Err(Refusal::new("stale", "changed somewhere else"));
            }
            r.rev = had.rev + 1;
            // What it does now may be other: what the old one holds goes back first.
            if self.running(&r.id) {
                self.finish(now, &r.id, false);
            }
            if let Some(run) = self.runs.get_mut(&r.id) {
                run.phase = Phase::Idle;
            }
            self.routines.routines[at] = r.clone();
        }
        self.save_routines()?;
        self.release(now, &r.id, "edited");
        self.look(now);
        Ok(r)
    }

    pub fn move_to(&mut self, now: Now, id: &str, to: usize) -> Result<(), Refusal> {
        self.writable()?;
        let at = self.routines.routines.iter().position(|r| r.id == id).ok_or_else(|| Refusal::new("unknown_routine", id))?;
        let r = self.routines.routines.remove(at);
        let to = to.min(self.routines.routines.len());
        self.routines.routines.insert(to, r);
        let saved = self.save_routines();
        self.rank_again(now);
        saved
    }

    pub fn delete(&mut self, now: Now, id: &str, base_rev: u64) -> Result<(), Refusal> {
        self.writable()?;
        let at = self.routines.routines.iter().position(|r| r.id == id).ok_or_else(|| Refusal::new("unknown_routine", id))?;
        if self.routines.routines[at].rev != base_rev {
            return Err(Refusal::new("stale", "changed somewhere else"));
        }
        if self.running(id) {
            self.finish(now, id, false);
        }
        self.routines.routines.remove(at);
        self.save_routines()?;
        self.release(now, id, "deleted");
        self.runs.remove(id);
        self.out.push(Out::State);
        Ok(())
    }

    /// Runs a routine for [`TRY_FOR`] and gives back; nothing is saved. Gives the trial's id,
    /// for [`Engine::untry`] when its connection closes.
    pub fn try_it(&mut self, now: Now, mut r: Routine) -> Result<String, Refusal> {
        if !self.readable {
            return Err(Refusal::new("not_ready", "routines.json could not be read"));
        }
        self.trial_seq += 1;
        r.id = format!("try-{}", self.trial_seq);
        r.enabled = true;
        r.end.restore = true; // A try always gives back.
        r.on = vec!["pc".into()];
        if let Err(f) = self.catalog.check(&r) {
            return Err(Refusal { code: f.code, why: f.why, at: Some(f.at) });
        }
        let id = r.id.clone();
        self.trials.insert(id.clone(), Trial { routine: r, until: now.at + TRY_FOR });
        self.start(now, &id);
        Ok(id)
    }

    pub fn untry(&mut self, now: Now, id: &str) {
        if self.trials.contains_key(id) {
            if self.running(id) {
                self.finish(now, id, false);
            }
            self.trials.remove(id);
            self.runs.remove(id);
        }
    }

    /// Reads `routines.json` again (changed by hand, or readable at last).
    pub fn reload(&mut self, now: Now, routines: Option<Routines>) {
        let Some(new) = routines else {
            // Broken by hand: what runs gives back, and nothing runs until it reads again.
            self.quit_for(now, "edited");
            self.readable = false;
            self.out.push(Out::State);
            return;
        };
        self.readable = true;
        self.saved = new.clone();
        let old = std::mem::replace(&mut self.routines, new);
        let ids: Vec<String> = self.runs.keys().filter(|id| !self.trials.contains_key(*id)).cloned().collect();
        for id in ids {
            let same = old.routines.iter().find(|r| r.id == id) == self.routines.routines.iter().find(|r| r.id == id);
            if !same {
                if self.running(&id) {
                    self.finish(now, &id, false);
                }
                self.release(now, &id, "edited");
                self.runs.remove(&id);
            }
        }
        self.rank_again(now);
        if self.routines.paused {
            self.quit_for(now, "stop_all");
        }
        self.out.push(Out::State);
        self.look(now);
    }

    // ---- state (pc.json) ----

    pub fn state(&self, now: Now, epoch: u64, seq: u64) -> Value {
        let routines: Vec<Value> = self
            .routines
            .routines
            .iter()
            .map(|r| {
                let run = self.runs.get(&r.id);
                let active = self.running(&r.id);
                let error = run.and_then(|x| x.error).or_else(|| {
                    if r.runs_here() { self.catalog.check(r).err().map(|f| f.code) } else { None }
                });
                json!({
                    "id": r.id, "rev": r.rev, "name": r.name, "icon": icon(r), "enabled": r.enabled,
                    "active": active, "waiting": [], "since_ms": if active { run.and_then(|x| x.since_ms) } else { None },
                    "resting_until_ms": run.and_then(|x| x.rest).map(|x| x.until().ms), "error": error,
                })
            })
            .collect();
        json!({
            "v": 1, "device": "pc", "name": "This PC", "reachable": true, "seen_ms": now.ms,
            "epoch": epoch, "seq": seq, "available": self.readable,
            "why": if self.readable { Value::Null } else { json!("unreadable") },
            "paused": self.routines.paused, "routines": routines,
        })
    }

    // ---- inside ----

    fn writable(&self) -> Result<(), Refusal> {
        if self.readable { Ok(()) } else { Err(Refusal::new("not_ready", "routines.json could not be read")) }
    }

    /// Not written: it goes back to what the file has, and nobody is told of a change.
    fn save_routines(&mut self) -> Result<(), Refusal> {
        self.out.push(Out::State);
        if let Err(e) = self.store.save_routines(&self.routines) {
            log::error!("routines.json: {e}");
            self.routines = self.saved.clone();
            return Err(Refusal::new("failed", e.to_string()));
        }
        self.saved = self.routines.clone();
        self.out.push(Out::Routines);
        Ok(())
    }

    fn new_id(&self, now: Now) -> String {
        let mut x = now.ms ^ (std::process::id() as u64).rotate_left(32) ^ now.at.elapsed().as_nanos() as u64;
        loop {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let id = format!("r-{:08x}", (x >> 32) as u32);
            if !self.routines.routines.iter().any(|r| r.id == id) {
                return id;
            }
        }
    }

    fn routine(&self, id: &str) -> Option<&Routine> {
        self.trials.get(id).map(|t| &t.routine).or_else(|| self.routines.routines.iter().find(|r| r.id == id))
    }

    fn rank(&self, id: &str) -> i64 {
        if self.trials.contains_key(id) {
            return -1;
        }
        self.routines.routines.iter().position(|r| r.id == id).map_or(i64::MAX, |i| i as i64)
    }

    /// The list's order changed: who wins each resource may be another now.
    fn rank_again(&mut self, now: Now) {
        for c in self.claims.values_mut() {
            for claim in c.iter_mut() {
                if let Some(i) = self.routines.routines.iter().position(|r| r.id == claim.routine) {
                    claim.rank = i as i64;
                }
            }
            c.sort_by_key(|c| c.rank);
        }
        let keys: Vec<Key> = self.claims.keys().cloned().collect();
        for k in keys {
            self.settle(now, &k);
        }
    }

    fn running(&self, id: &str) -> bool {
        self.runs.get(id).is_some_and(|r| matches!(r.phase, Phase::Active | Phase::Leaving { .. }))
    }

    /// Looks at every routine's trigger.
    fn look(&mut self, now: Now) {
        if self.paying_until.is_some() || !self.readable {
            return;
        }
        let ids: Vec<String> = self.routines.routines.iter().map(|r| r.id.clone()).collect();
        for id in ids {
            let r = self.routine(&id).unwrap();
            let can = !self.routines.paused && r.enabled && r.runs_here() && self.catalog.check(r).is_ok();
            let on = can && self.triggered(r);
            let window = self.front.as_ref().map(|f| f.window.clone());
            let after = r.end.after_ms.or_else(|| self.catalog.trigger(&r.when.id)?.end_after_ms).unwrap_or(0);
            let run = self.runs.entry(id.clone()).or_default();
            // While it rests as well: how long he was out of the app is asked at the end.
            if on != run.here {
                run.here = on;
                *(if on { &mut run.came_at } else { &mut run.left_at }) = Some(now.at);
            }
            if let Some(rest) = run.rest {
                if !now.past(rest.since, rest.long) {
                    continue;
                }
                self.end_rest(now, &id, "over");
            }
            let run = self.runs.get_mut(&id).unwrap();
            // Only `loop` holds it until he turns it on again; another error is tried at the next start.
            if run.error == Some("loop") && !matches!(run.phase, Phase::Active | Phase::Leaving { .. }) {
                continue;
            }
            match (run.phase, on) {
                (Phase::Idle, true) => self.start(now, &id),
                (Phase::Active, true) | (Phase::Leaving { .. }, true) => {
                    run.phase = Phase::Active;
                    run.window = window;
                }
                (Phase::Active, false) if !can => self.finish(now, &id, false),
                (Phase::Active, false) => {
                    run.phase = Phase::Leaving { until: now.at + Duration::from_millis(after) };
                    if after == 0 {
                        self.finish(now, &id, true);
                    }
                }
                (Phase::Leaving { .. }, false) if !can => self.finish(now, &id, false),
                (Phase::Held, false) => run.phase = Phase::Idle,
                _ => {}
            }
        }
    }

    fn triggered(&self, r: &Routine) -> bool {
        if self.locked {
            return false;
        }
        match r.when.id.as_str() {
            "app.front" => {
                let Some(app) = r.when.params.get("app").and_then(|a| serde_json::from_value::<AppRef>(a.clone()).ok()) else {
                    return false;
                };
                self.front.as_ref().is_some_and(|f| app.matches(&f.app_id, &f.title))
            }
            _ => false,
        }
    }

    fn start(&mut self, now: Now, id: &str) {
        let ours = self.moved_at.is_some_and(|t| now.at.duration_since(t) <= OURS_WITHIN);
        let run = self.runs.entry(id.to_string()).or_default();
        while run.starts.front().is_some_and(|(t, _)| now.at.duration_since(*t) >= LOOP_SPAN) {
            run.starts.pop_front();
        }
        run.starts.push_back((now.at, ours));
        if run.starts.len() > LOOP_STARTS {
            self.brake(now, id);
            return;
        }
        run.error = None;
        run.phase = Phase::Active;
        run.since_ms = Some(now.ms);
        run.window = self.front.as_ref().map(|f| f.window.clone());
        self.store.record(&Record::bare(now, id, "start"));
        self.out.push(Out::State);
        let steps = self.routine(id).map(|r| r.steps.clone()).unwrap_or_default();
        self.steps(now, id, steps, false);
    }

    /// Too many starts: what it held is already given back, and this start changes nothing.
    /// It rests; or, if each start but the first was our own doing, it is stopped.
    fn brake(&mut self, now: Now, id: &str) {
        self.asks += 1;
        let key = AskKey { n: self.asks };
        let run = self.runs.get_mut(id).unwrap();
        run.phase = Phase::Idle;
        if run.starts.iter().skip(1).all(|(_, ours)| *ours) {
            run.error = Some("loop");
            run.said_loop = Some(key);
            self.store.record(&Record { code: Some("loop".into()), ..Record::bare(now, id, "fail") });
            self.out.push(Out::Loop { key, routine: id.into() });
        } else {
            if run.rested_at.is_none_or(|t| now.past(t, REST_FORGET)) {
                run.rests = 0;
            }
            let rest = Rest { since: now, long: REST[run.rests.min(REST.len() - 1)], key };
            run.rests += 1;
            run.rested_at = Some(now);
            run.rest = Some(rest);
            run.error = None;
            let until_ms = rest.until().ms;
            self.store.record(&Record { to: Some(json!(until_ms)), ..Record::bare(now, id, "rest") });
            self.out.push(Out::Rest { key, routine: id.into(), until_ms });
        }
        self.out.push(Out::State);
    }

    /// The rest is over (`why`: `over`, `resumed`, `off`, `stop_all`, `edited`, `deleted`, `quit`),
    /// and the starts are counted from none.
    fn end_rest(&mut self, now: Now, id: &str, why: &str) {
        let Some(run) = self.runs.get_mut(id) else { return };
        let Some(rest) = run.rest.take() else { return };
        run.starts.clear();
        self.out.push(Out::CloseAsk { key: rest.key });
        self.store.record(&Record { why: Some(why.into()), ..Record::bare(now, id, "rested") });
        self.out.push(Out::State);
    }

    /// No error any more, and its notice goes.
    fn end_loop(&mut self, id: &str) {
        let Some(run) = self.runs.get_mut(id) else { return };
        run.error = None;
        run.starts.clear();
        if let Some(key) = run.said_loop.take() {
            self.out.push(Out::CloseAsk { key });
        }
    }

    /// Turned off, changed or gone: as if it had never started too often.
    fn release(&mut self, now: Now, id: &str, why: &str) {
        self.end_rest(now, id, why);
        self.end_loop(id);
        if let Some(run) = self.runs.get_mut(id) {
            run.rests = 0;
            run.rested_at = None;
        }
    }

    /// Ends a run: closes its question, drops its waits, gives back what it holds.
    /// `end.restore` false keeps what it set only when the trigger ended by itself
    /// (`by_itself`): turned off, stopped, deleted or on leaving, everything goes back.
    fn finish(&mut self, now: Now, id: &str, by_itself: bool) {
        let Some(run) = self.runs.get_mut(id) else { return };
        run.phase = Phase::Idle;
        run.left_at = Some(now.at);
        run.since_ms = None;
        run.waits.clear();
        if let Some(key) = run.ask.take() {
            self.out.push(Out::CloseAsk { key });
        }
        let restore = !by_itself || self.routine(id).is_none_or(|r| r.end.restore);
        let mut keys: Vec<Key> =
            self.claims.iter().filter(|(_, c)| c.iter().any(|c| c.routine == id)).map(|(k, _)| k.clone()).collect();
        keys.sort_by_key(Key::turn);
        for k in keys {
            let claims = self.claims.get_mut(&k).unwrap();
            claims.retain(|c| c.routine != id);
            if !restore && claims.is_empty() {
                // It keeps what it set: nothing is owed any more.
                self.owed.owed.retain(|d| d.key() != k);
                self.save_owed(now);
            }
            self.settle(now, &k);
        }
        self.store.record(&Record::bare(now, id, "end"));
        self.out.push(Out::State);
    }

    /// Runs a list of steps in order; a `wait` holds the rest of its own list.
    /// `clicked`: he has just asked for them, so what they do is his doing.
    fn steps(&mut self, now: Now, id: &str, list: Vec<Step>, clicked: bool) {
        let mut list = list.into_iter();
        while let Some(s) = list.next() {
            if !self.running(id) {
                return;
            }
            match s.id.as_str() {
                "ask" => self.ask(now, id, &s, false),
                "ask.again" => {
                    if let Some(ask) = self.routine(id).and_then(|r| r.steps.iter().find(|s| s.id == "ask").cloned()) {
                        self.ask(now, id, &ask, true);
                    }
                }
                "wait" => {
                    let ms = s.int("for_ms").unwrap_or(0);
                    let run = self.runs.get_mut(id).unwrap();
                    run.waits.push((now.at + Duration::from_millis(ms), list.by_ref().collect()));
                    return;
                }
                "app.leave" => {
                    // In a try the window in front is the one he tries it from.
                    if !self.trials.contains_key(id)
                        && let Some(window) = self.runs.get(id).and_then(|r| r.window.clone()) {
                        self.out.push(Out::Minimize { window });
                        if !clicked {
                            self.moved_at = Some(now.at);
                        }
                    }
                }
                "screen.gray" | "sound.volume" | "screen.brightness" => self.act(now, id, &s),
                other => log::warn!("{id}: step {other} is not run here"),
            }
        }
    }

    fn ask(&mut self, now: Now, id: &str, s: &Step, again: bool) {
        let ask = self.catalog.action("ask").unwrap();
        let again_after = self.catalog.value(ask, s, "again_after_ms").and_then(Value::as_u64).unwrap_or(0);
        let timeout_ms = self.catalog.value(ask, s, "no_answer_after_ms").and_then(Value::as_u64).unwrap_or(60_000);
        let run = self.runs.get_mut(id).unwrap();
        // Out for less than again_after: the gray comes, the question does not. Out until he came
        // back, not until now: he may have been in the app while the routine rested.
        let came = run.came_at.unwrap_or(now.at);
        if !again && run.left_at.is_some_and(|t| came.saturating_duration_since(t) < Duration::from_millis(again_after)) {
            return;
        }
        if let Some(old) = run.ask.take() {
            self.out.push(Out::CloseAsk { key: old });
        }
        self.asks += 1;
        let key = AskKey { n: self.asks };
        self.runs.get_mut(id).unwrap().ask = Some(key);
        let answers = s.answers().into_iter().map(|a| a.text).collect();
        self.out.push(Out::Ask { key, routine: id.into(), text: s.str("text").unwrap_or_default().into(), answers, timeout_ms });
    }

    /// An action that changes something: what it wants, on which keys.
    fn act(&mut self, now: Now, id: &str, s: &Step) {
        let entry = self.catalog.action(&s.id).unwrap();
        let wanted: Vec<(Key, Value)> = match s.id.as_str() {
            "screen.gray" => {
                let on = self.catalog.value(entry, s, "on").and_then(Value::as_bool).unwrap_or(true);
                vec![(Key::of(FILTER), json!(if on { GRAY } else { NO_FILTER }))]
            }
            "sound.volume" => {
                let level = self.catalog.value(entry, s, "level").and_then(Value::as_u64).unwrap_or(40);
                match self.hands.sink() {
                    Ok(sink) => vec![(Key::by(VOLUME, &sink), json!(level))],
                    Err(why) => {
                        self.refuse(now, id, &s.id, &Key::of(VOLUME), "failed", why);
                        return;
                    }
                }
            }
            "screen.brightness" => {
                let level = self.catalog.value(entry, s, "level").and_then(Value::as_u64).unwrap_or(30);
                let display = self.catalog.value(entry, s, "display").and_then(Value::as_str).unwrap_or("all").to_string();
                let displays = if display == "all" { self.hands.displays() } else { vec![display] };
                displays.into_iter().map(|d| (Key::by(BRIGHTNESS, &d), json!(level))).collect()
            }
            _ => return,
        };
        for (key, value) in wanted {
            self.claim(now, id, &s.id, key, value);
        }
    }

    fn claim(&mut self, now: Now, id: &str, action: &str, key: Key, value: Value) {
        // Already owed: still what we set? If not, it was changed from outside: his change wins
        // over the old routines, and this one, starting again, begins from what is there now.
        if let Some(d) = self.owed.owed.iter().find(|d| d.key() == key).cloned() {
            match self.read(now, id, action, &key) {
                Some(cur) if d.ours(&cur) => {}
                Some(_) => self.drop_debt(now, &key, "kept"),
                None => return,
            }
        }
        let rank = self.rank(id);
        let claims = self.claims.entry(key.clone()).or_default();
        claims.retain(|c| c.routine != id);
        claims.push(Claim { routine: id.into(), rank, action: action.into(), value });
        claims.sort_by_key(|c| c.rank);
        self.settle(now, &key);
    }

    /// Puts `key` where its claims say: the top one's value, or what was there before all of them.
    fn settle(&mut self, now: Now, key: &Key) {
        let top = self.claims.get(key).and_then(|c| c.first()).cloned();
        let debt = self.owed.owed.iter().find(|d| &d.key() == key).cloned();
        match (top, debt) {
            (None, None) => {
                self.claims.remove(key);
            }
            (None, Some(d)) => {
                self.claims.remove(key);
                self.give_back(now, d);
            }
            (Some(top), None) => {
                let Some(cur) = self.read(now, &top.routine, &top.action, key) else {
                    self.unclaim(key, &top.routine);
                    return;
                };
                if same(&cur, &top.value) {
                    return; // Already so: nothing changes, nothing is owed.
                }
                if key.resource == FILTER && !(same(&cur, &json!(NO_FILTER)) || same(&cur, &json!(GRAY))) {
                    // Another filter (for colour blindness) is his: never swapped.
                    self.refuse(now, &top.routine, &top.action, key, "in_use", "another filter is on");
                    self.unclaim(key, &top.routine);
                    return;
                }
                self.owed.owed.push(Debt {
                    resource: key.resource.clone(),
                    by: key.by.clone(),
                    action: top.action.clone(),
                    before: cur.clone(),
                    set: top.value.clone(),
                    was: None,
                    routine: top.routine.clone(),
                    at_ms: now.ms,
                });
                if !self.save_owed(now) {
                    self.owed.owed.retain(|d| &d.key() != key);
                    self.refuse(now, &top.routine, &top.action, key, "failed", "the debt could not be written");
                    self.unclaim(key, &top.routine);
                    return;
                }
                self.change(now, &top, key, cur);
            }
            (Some(top), Some(d)) => {
                if d.was.is_none() && same(&d.set, &top.value) {
                    return;
                }
                let Some(cur) = self.read(now, &top.routine, &top.action, key) else {
                    self.again_soon(now, key);
                    return;
                };
                if !d.ours(&cur) {
                    // Changed from outside while owed: his change stays; the claims start from it.
                    self.drop_debt(now, key, "kept");
                    self.settle(now, key);
                    return;
                }
                let at = self.owed.owed.iter().position(|x| &x.key() == key).unwrap();
                self.owed.owed[at].set = top.value.clone();
                self.owed.owed[at].was = Some(cur.clone());
                self.owed.owed[at].routine = top.routine.clone();
                self.owed.owed[at].action = top.action.clone();
                if !self.save_owed(now) {
                    self.owed.owed[at] = d;
                    self.again_soon(now, key);
                    return;
                }
                self.change(now, &top, key, cur);
            }
        }
    }

    fn change(&mut self, now: Now, top: &Claim, key: &Key, from: Value) {
        let there = match self.hands.write(key, &top.value) {
            Ok(there) => there,
            Err(why) => {
                // A write that failed may have been done all the same (the answer got lost).
                // Only what is read now says, and the debt goes only when it was not done.
                let cur = self.hands.read(key).ok();
                match cur {
                    Some(cur) if same(&cur, &top.value) => cur,
                    cur => {
                        if cur.is_some_and(|c| same(&c, &from)) {
                            self.not_changed(now, key, from);
                        }
                        self.refuse(now, &top.routine, &top.action, key, "failed", why);
                        self.unclaim(key, &top.routine);
                        if self.owed.owed.iter().any(|d| &d.key() == key) {
                            self.again_soon(now, key);
                        }
                        return;
                    }
                }
            }
        };
        if let Some(d) = self.owed.owed.iter_mut().find(|d| &d.key() == key)
            && (d.was.is_some() || !same(&d.set, &there))
        {
            d.was = None;
            d.set = there.clone();
            self.save_owed(now);
        }
        self.store.record(&Record {
            action: Some(top.action.clone()),
            by: key.by.clone(),
            from: Some(from),
            to: Some(there),
            ..Record::bare(now, &top.routine, "set")
        });
    }

    /// The change was not done: nothing is owed for it. A debt stays only for what another
    /// routine had set before it.
    fn not_changed(&mut self, now: Now, key: &Key, from: Value) {
        let Some(at) = self.owed.owed.iter().position(|d| &d.key() == key) else { return };
        if same(&self.owed.owed[at].before, &from) {
            self.owed.owed.remove(at);
        } else {
            self.owed.owed[at].set = from;
            self.owed.owed[at].was = None;
        }
        self.save_owed(now);
    }

    fn again_soon(&mut self, now: Now, key: &Key) {
        let (times, at) = self.late.entry(key.clone()).or_insert((0, now.at));
        let wait = if key.resource == FILTER { RETRY } else { RETRY.saturating_mul(1 << (*times).min(10)).min(RETRY_MAX) };
        *times += 1;
        *at = now.at + wait;
    }

    /// What failed, when its time comes: given back, or put where its claims say.
    fn try_again(&mut self, now: Now) {
        let mut due: Vec<Key> = self.late.iter().filter(|(_, (_, at))| *at <= now.at).map(|(k, _)| k.clone()).collect();
        due.sort_by_key(Key::turn);
        for k in due {
            let top = self.claims.get(&k).and_then(|c| c.first()).map(|t| t.value.clone());
            let debt = self.owed.owed.iter().find(|d| d.key() == k).cloned();
            match (debt, top) {
                (Some(d), None) => self.give_back(now, d),
                (Some(d), Some(v)) if d.was.is_some() || !same(&d.set, &v) => self.settle(now, &k),
                _ => {}
            }
            // Not put off again: it is done, or there is nothing left to do.
            if self.late.get(&k).is_some_and(|(_, at)| *at <= now.at) {
                self.late.remove(&k);
            }
        }
        self.first_paid();
    }

    /// The old debts are paid: the triggers may be looked at (by the caller, if it does).
    fn first_paid(&mut self) {
        if self.owed.owed.iter().all(|d| self.claims.get(&d.key()).is_some_and(|c| !c.is_empty())) {
            self.paying_until = None;
        }
    }

    /// Gives a debt back, if what is there is still what we set.
    fn give_back(&mut self, now: Now, d: Debt) {
        let key = d.key();
        match self.hands.read(&key) {
            Err(why) => {
                log::warn!("{}: could not read it to give back: {why}", key.resource);
                self.again_soon(now, &key);
            }
            Ok(cur) if !d.ours(&cur) => self.drop_debt(now, &key, "kept"),
            Ok(cur) => match self.hands.write(&key, &d.before) {
                Ok(_) => {
                    self.owed.owed.retain(|x| x.key() != key);
                    self.late.remove(&key);
                    self.save_owed(now);
                    self.store.record(&Record {
                        action: Some(d.action.clone()),
                        by: d.by.clone(),
                        from: Some(cur),
                        to: Some(d.before.clone()),
                        ..Record::bare(now, &d.routine, "back")
                    });
                }
                Err(why) => {
                    log::warn!("{}: could not give back: {why}", key.resource);
                    self.again_soon(now, &key);
                }
            },
        }
    }

    /// Pays every debt no claim holds (on start, on leaving), the filter first. Looks at no
    /// trigger: nothing starts while leaving.
    fn pay_all(&mut self, now: Now) {
        let mut free: Vec<Debt> = self
            .owed
            .owed
            .iter()
            .filter(|d| self.claims.get(&d.key()).is_none_or(|c| c.is_empty()))
            .cloned()
            .collect();
        free.sort_by_key(|d| d.key().turn());
        for d in free {
            self.give_back(now, d);
        }
        self.first_paid();
    }

    fn drop_debt(&mut self, now: Now, key: &Key, what: &str) {
        let Some(d) = self.owed.owed.iter().find(|d| &d.key() == key).cloned() else { return };
        self.owed.owed.retain(|x| &x.key() != key);
        self.late.remove(key);
        self.save_owed(now);
        // The routines on it stop holding it, until they start again.
        self.claims.remove(key);
        self.store.record(&Record { action: Some(d.action), by: d.by, ..Record::bare(now, &d.routine, what) });
    }

    fn unclaim(&mut self, key: &Key, id: &str) {
        if let Some(c) = self.claims.get_mut(key) {
            c.retain(|c| c.routine != id);
            if c.is_empty() {
                self.claims.remove(key);
            }
        }
    }

    fn read(&mut self, now: Now, id: &str, action: &str, key: &Key) -> Option<Value> {
        // A read that failed is not «off»: once more, then it is said.
        match self.hands.read(key).or_else(|_| self.hands.read(key)) {
            Ok(v) => Some(v),
            Err(why) => {
                self.refuse(now, id, action, key, "failed", why);
                None
            }
        }
    }

    fn refuse(&mut self, now: Now, id: &str, action: &str, key: &Key, code: &'static str, why: impl Into<String>) {
        let why = why.into();
        log::warn!("{id}: {action}: {code}: {why}");
        if let Some(run) = self.runs.get_mut(id)
            && run.error.is_none()
        {
            run.error = Some(code);
        }
        self.store.record(&Record {
            action: Some(action.into()),
            by: key.by.clone(),
            code: Some(code.into()),
            why: Some(why),
            ..Record::bare(now, id, "fail")
        });
        self.out.push(Out::State);
    }

    fn save_owed(&mut self, now: Now) -> bool {
        match self.store.save_owed(&self.owed) {
            Ok(()) => true,
            Err(e) => {
                log::error!("owed.json: {e}");
                self.store.record(&Record { code: Some("failed".into()), why: Some(format!("owed.json: {e}")), ..Record::bare(now, "", "fail") });
                false
            }
        }
    }
}

impl Record {
    fn bare(now: Now, routine: &str, what: &str) -> Self {
        Self { at_ms: now.ms, routine: routine.into(), what: what.into(), action: None, by: None, from: None, to: None, code: None, why: None }
    }
}

/// The id of a routine he made: `r-` and 8 hex digits.
fn made_id(id: &str) -> bool {
    id.strip_prefix("r-").is_some_and(|x| x.len() == 8 && x.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Values the same: numbers by value (a volume read as 40.0 is 40).
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 0.5,
        _ => a == b,
    }
}

fn icon(r: &Routine) -> Value {
    match r.when.params.get("app").and_then(|a| serde_json::from_value::<AppRef>(a.clone()).ok()) {
        Some(AppRef::Site { name, .. }) | Some(AppRef::App { name, .. }) => json!({ "app": name }),
        None => json!({ "catalog": Catalog::get().trigger(&r.when.id).map(|t| t.icon.clone()) }),
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
