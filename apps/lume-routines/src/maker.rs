// SPDX-License-Identifier: GPL-3.0-only
//! A routine being made or changed, in three steps: when, do, check. What
//! there is to choose is the catalogue's; nothing here knows an action by name.

use lume_routines::catalog::{ANSWER_MAX, Catalog, Entry, Param};
use lume_routines::routine::{End, Routine, Step, good_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::draft::Draft;
use crate::sentence::{self, Lists, Part};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Page {
    When,
    Do,
    Check,
}

impl Page {
    pub const ALL: [(Page, &'static str); 3] = [(Page::When, "1  When"), (Page::Do, "2  Do"), (Page::Check, "3  Check")];
}

/// An answer of a question: the action it is of, the parameter, its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub act: usize,
    pub param: String,
    pub nth: usize,
}

/// Whose parameter it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spot {
    When,
    Do(usize),
    /// A step of what an answer does.
    Then(Answer, usize),
}

/// What is asked before going on.
#[derive(Debug, Clone, PartialEq)]
pub enum Asked {
    /// To leave it unsaved: to the list, or with the window when it could
    /// not be kept.
    Leave { close: bool },
    Delete,
    /// To erase it all the same: it was changed somewhere else, to this `rev`.
    DeleteNewer(u64),
    /// It was changed somewhere else, to this.
    Stale(Box<Routine>),
    /// It was erased somewhere else: to save it as a new one.
    Gone,
}

/// What was sent to be saved, until it is known to be or not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sent {
    /// As it was in the maker, and as it was sent.
    made: Routine,
    routine: Routine,
}

/// It but for its name in the engine and how many times it was changed.
fn bare(routine: &Routine) -> Routine {
    Routine { id: String::new(), rev: 0, ..routine.clone() }
}

/// A name for a new one, drawn by chance: with the same one sent again, there
/// is never a second of it.
fn fresh() -> String {
    use std::hash::{BuildHasher, Hasher};
    let drawn = std::hash::RandomState::new().build_hasher().finish();
    format!("r-{:08x}", drawn >> 32)
}

impl Sent {
    /// It among `all`, once it was saved.
    fn found<'a>(&self, all: &'a [Routine]) -> Option<&'a Routine> {
        all.iter().find(|r| {
            // A new one just made is ours whatever it says: it may be of the
            // time before, with no answer either.
            let made = self.routine.rev == 0 && r.rev == 1;
            r.id == self.routine.id && r.rev > self.routine.rev && (made || bare(r) == bare(&self.routine))
        })
    }
}

#[derive(Debug, Clone)]
pub enum Edit {
    Page(Page),
    Part(Part),
    Query(String),
    Group(Option<String>),
    Trigger(String),
    /// Adds the action, or goes to it where it already is.
    Act(String),
    Remove(usize),
    Set(Spot, String, Value),
    Text(Spot, String, String),
    AnswerAdd(usize, String),
    AnswerRemove(Answer),
    AnswerSays(Answer, String),
    /// Shows what an answer may do, or no more.
    Then(Option<Answer>),
    ThenAdd(Answer, String),
    ThenRemove(Answer, usize),
    Name(String),
    Restore(bool),
    After(u64),
}

#[derive(Debug, Clone)]
pub struct Maker {
    /// Which one opened in this window it is: an answer is of one of them.
    pub nth: u64,
    pub routine: Routine,
    /// As it was when it was opened.
    was: Routine,
    pub page: Page,
    /// The action whose parameters are shown.
    pub at: Option<usize>,
    pub query: String,
    pub group: Option<String>,
    pub then: Option<Answer>,
    pub asked: Option<Asked>,
    /// Being saved or erased: the engine has it.
    pub busy: bool,
    pub trying: bool,
    pub trouble: Option<String>,
    /// The `id` it is saved with while it has none.
    pub fresh: String,
    sent: Option<Sent>,
}

impl Maker {
    /// A new one. With one trigger to choose from, it is chosen.
    pub fn new(catalog: &Catalog) -> Maker {
        let when = match &catalog.triggers[..] {
            [only] => given(only),
            _ => Step::new("", json!({})),
        };
        Maker::of(Routine { id: String::new(), rev: 0, name: String::new(), enabled: true, on: vec!["pc".into()], when, steps: Vec::new(), end: End::default() })
    }

    pub fn of(routine: Routine) -> Maker {
        let page = if routine.id.is_empty() { Page::When } else { Page::Do };
        Maker {
            nth: 0,
            was: routine.clone(),
            routine,
            page,
            at: None,
            query: String::new(),
            group: None,
            then: None,
            asked: None,
            busy: false,
            trying: false,
            trouble: None,
            fresh: fresh(),
            sent: None,
        }
    }

    /// One left when the window closed.
    pub fn back(draft: Draft) -> Maker {
        Maker { was: draft.was, page: draft.page, fresh: draft.fresh, sent: draft.sent, ..Maker::of(draft.routine) }
    }

    /// What of it would be lost.
    pub fn draft(&self) -> Option<Draft> {
        self.changed().then(|| Draft::new(self.page, self.was.clone(), self.routine.clone(), self.fresh.clone(), self.sent.clone()))
    }

    /// What goes to the engine of `routine`, which is it finished.
    pub fn send(&mut self, mut routine: Routine) -> Routine {
        (self.busy, self.trouble) = (true, None);
        if self.is_new() {
            routine.id = self.fresh.clone();
        }
        self.sent = Some(Sent { made: self.routine.clone(), routine: routine.clone() });
        routine
    }

    /// Whether it is, or was, on its way to be saved.
    #[cfg(test)]
    pub fn sends(&self) -> bool {
        self.sent.is_some()
    }

    /// The engine said no: nothing was saved.
    pub fn not_saved(&mut self) {
        self.sent = None;
    }

    /// Whether what had no answer is among `all`, and so all of this is saved.
    /// Changed since, it goes on from there.
    pub fn settled(&mut self, all: &[Routine]) -> bool {
        if self.busy {
            return false;
        }
        let Some((saved, sent)) = self.sent.as_ref().and_then(|sent| Some((sent.found(all)?.clone(), sent.clone()))) else { return false };
        (self.sent, self.trouble) = (None, None);
        (self.routine.id, self.routine.rev) = (saved.id.clone(), saved.rev);
        let all_of_it = bare(&self.routine) == bare(&sent.made) && bare(&saved) == bare(&sent.routine);
        self.was = saved;
        all_of_it
    }

    /// To be saved as one of its own.
    pub fn renew(&mut self) {
        (self.routine.id, self.routine.rev, self.fresh) = (String::new(), 0, fresh());
    }

    pub fn is_new(&self) -> bool {
        self.routine.id.is_empty()
    }

    pub fn changed(&self) -> bool {
        self.routine != self.was
    }

    /// Whether all of a step is chosen, to go on from it.
    pub fn ready(&self, page: Page, catalog: &Catalog) -> bool {
        let mut routine = self.routine.clone();
        if !good_id(&routine.id) {
            routine.id = "r-0".into();
        }
        if page == Page::When {
            routine.steps.clear();
        } else if routine.steps.is_empty() {
            return false;
        }
        // One of a newer Lume is kept as it came.
        catalog.check(&routine).map_or_else(|fault| fault.code == "unsupported" && !routine.when.id.is_empty(), |()| true)
    }

    /// Whether `page` can be gone to.
    pub fn open(&self, page: Page, catalog: &Catalog) -> bool {
        match page {
            Page::When => true,
            Page::Do => self.ready(Page::When, catalog),
            Page::Check => self.ready(Page::When, catalog) && self.ready(Page::Do, catalog),
        }
    }

    /// It as it is saved: with a name.
    pub fn finished(&self, catalog: &Catalog, lists: &Lists) -> Routine {
        let mut routine = self.routine.clone();
        routine.name = routine.name.trim().to_string();
        if routine.name.is_empty() {
            routine.name = sentence::suggested(&routine, catalog, lists);
        }
        routine
    }

    fn go(&mut self, page: Page) {
        if self.page != page {
            (self.page, self.group) = (page, None);
            self.query.clear();
        }
    }

    pub fn update(&mut self, edit: Edit, catalog: &Catalog) {
        self.trouble = None;
        match edit {
            Edit::Page(page) if self.open(page, catalog) => self.go(page),
            Edit::Page(_) => {}
            Edit::Part(Part::When) => self.go(Page::When),
            Edit::Part(Part::Do(i)) if self.open(Page::Do, catalog) => {
                self.go(Page::Do);
                self.at = (i < self.routine.steps.len()).then_some(i);
                self.then = None;
            }
            Edit::Part(Part::Do(_)) => {}
            Edit::Part(Part::End) => self.routine.end.restore = !self.routine.end.restore,
            Edit::Query(query) => self.query = query,
            Edit::Group(group) => self.group = group,
            Edit::Trigger(id) => {
                if let Some(entry) = catalog.trigger(&id).filter(|_| self.routine.when.id != id) {
                    self.routine.when = given(entry);
                }
            }
            Edit::Act(id) => {
                self.then = None;
                self.at = self.routine.steps.iter().position(|step| step.id == id);
                if self.at.is_none()
                    && let Some(entry) = catalog.action(&id)
                {
                    self.routine.steps.push(given(entry));
                    self.at = Some(self.routine.steps.len() - 1);
                }
            }
            Edit::Remove(i) => {
                if i < self.routine.steps.len() {
                    self.routine.steps.remove(i);
                }
                (self.at, self.then) = (None, None);
            }
            Edit::Set(spot, id, value) => self.set(&spot, id, value),
            Edit::Text(spot, id, text) => {
                let most = self.entry(&spot, catalog).and_then(|entry| entry.params.iter().find(|p| p.id == id)).and_then(|p| p.max);
                let text: String = text.chars().take(most.map_or(usize::MAX, |most| most as usize)).collect();
                self.set(&spot, id, text.into());
            }
            Edit::AnswerAdd(act, param) => {
                if let Some(list) = self.answers(act, &param) {
                    list.push(json!({ "text": "", "do": [] }));
                }
            }
            Edit::AnswerRemove(answer) => {
                self.then = None;
                if let Some(list) = self.answers(answer.act, &answer.param)
                    && answer.nth < list.len()
                {
                    list.remove(answer.nth);
                }
            }
            Edit::AnswerSays(answer, text) => {
                if let Some(of) = self.answer(&answer) {
                    of["text"] = text.chars().take(ANSWER_MAX).collect::<String>().into();
                }
            }
            Edit::Then(answer) => self.then = answer,
            Edit::ThenAdd(answer, id) => {
                self.then = None;
                if let Some(entry) = catalog.action(&id)
                    && let Ok(step) = serde_json::to_value(given(entry))
                    && let Some(of) = self.answer(&answer)
                {
                    match of["do"].as_array_mut() {
                        Some(steps) => steps.push(step),
                        None => of["do"] = json!([step]),
                    }
                }
            }
            Edit::ThenRemove(answer, i) => {
                if let Some(steps) = self.answer(&answer).and_then(|of| of["do"].as_array_mut())
                    && i < steps.len()
                {
                    steps.remove(i);
                }
            }
            Edit::Name(name) => self.routine.name = name,
            Edit::Restore(on) => self.routine.end.restore = on,
            Edit::After(ms) => self.routine.end.after_ms = Some(ms),
        }
    }

    fn set(&mut self, spot: &Spot, id: String, value: Value) {
        match spot {
            Spot::When => {
                self.routine.when.params.insert(id, value);
            }
            Spot::Do(i) => {
                if let Some(step) = self.routine.steps.get_mut(*i) {
                    step.params.insert(id, value);
                }
            }
            Spot::Then(answer, i) => {
                if let Some(step) = self.answer(answer).and_then(|of| of["do"].get_mut(*i)).filter(|step| step.is_object()) {
                    step["params"][id] = value;
                }
            }
        }
    }

    fn entry<'a>(&self, spot: &Spot, catalog: &'a Catalog) -> Option<&'a Entry> {
        match spot {
            Spot::When => catalog.trigger(&self.routine.when.id),
            Spot::Do(i) => catalog.action(&self.routine.steps.get(*i)?.id),
            Spot::Then(answer, i) => {
                let step = self.routine.steps.get(answer.act)?;
                catalog.action(step.params.get(&answer.param)?.get(answer.nth)?["do"].get(*i)?["id"].as_str()?)
            }
        }
    }

    fn answers(&mut self, act: usize, param: &str) -> Option<&mut Vec<Value>> {
        self.routine.steps.get_mut(act)?.params.get_mut(param)?.as_array_mut()
    }

    fn answer(&mut self, answer: &Answer) -> Option<&mut Value> {
        self.answers(answer.act, &answer.param)?.get_mut(answer.nth).filter(|of| of.is_object())
    }

    /// The catalogue's entries of this step that the search and the group leave.
    pub fn found<'a>(&self, entries: &'a [Entry]) -> Vec<&'a Entry> {
        entries.iter().filter(|e| self.group.as_ref().is_none_or(|group| *group == e.group) && matches(&self.query, &[&e.name.en, &e.phrase.en])).collect()
    }
}

/// Every word of `query` is in one of `of`.
pub fn matches(query: &str, of: &[&str]) -> bool {
    query.split_whitespace().all(|word| of.iter().any(|text| text.to_lowercase().contains(&word.to_lowercase())))
}

/// `entry` as it is first put: with what the catalogue says of its parameters.
fn given(entry: &Entry) -> Step {
    let mut step = Step::new(&entry.id, json!({}));
    for param in &entry.params {
        if let Some(value) = first(param) {
            step.params.insert(param.id.clone(), value);
        }
    }
    step
}

fn first(param: &Param) -> Option<Value> {
    match (param.kind.as_str(), &param.default) {
        ("text", Some(words)) => sentence::text(words).map(Value::from),
        ("answers", None) => Some(vec![json!({ "text": "Continue", "do": [] }); param.min.unwrap_or(1).max(1) as usize].into()),
        (_, default) => default.clone(),
    }
}

/// The durations to choose from between a parameter's ends, with the one it
/// has now.
pub fn durations(min: Option<u64>, max: Option<u64>, now: u64) -> Vec<u64> {
    const SOME: [u64; 9] = [0, 10_000, 30_000, 60_000, 300_000, 900_000, 1_800_000, 3_600_000, 7_200_000];
    let within = |ms: &u64| *ms >= min.unwrap_or(0) && max.is_none_or(|max| *ms <= max);
    let mut all: Vec<u64> = SOME.into_iter().filter(within).collect();
    if !all.contains(&now) {
        all.push(now);
        all.sort_unstable();
    }
    all
}

#[cfg(test)]
mod tests {
    use lume_routines::routine::Routines;

    use super::*;

    fn youtube() -> Value {
        json!({ "kind": "site", "name": "YouTube", "title": "YouTube" })
    }

    /// The contract's routine, made by hand from nothing.
    #[test]
    fn the_contracts_routine_is_made_in_three_steps() {
        let catalog = Catalog::get();
        let mut maker = Maker::new(catalog);
        assert!(!maker.changed() && !maker.open(Page::Do, catalog));
        maker.update(Edit::Page(Page::Do), catalog);
        assert_eq!(maker.page, Page::When, "there is no app yet");

        let mut tell = |edit: Edit| maker.update(edit, catalog);
        tell(Edit::Trigger("app.front".into()));
        tell(Edit::Set(Spot::When, "app".into(), youtube()));
        tell(Edit::Page(Page::Do));
        tell(Edit::Act("ask".into()));
        let nth = |nth| Answer { act: 0, param: "answers".into(), nth };
        tell(Edit::AnswerSays(nth(0), "Work video".into()));
        tell(Edit::AnswerAdd(0, "answers".into()));
        tell(Edit::AnswerSays(nth(1), "5 minutes".into()));
        tell(Edit::ThenAdd(nth(1), "wait".into()));
        tell(Edit::ThenAdd(nth(1), "ask.again".into()));
        tell(Edit::AnswerAdd(0, "answers".into()));
        assert!(!maker.open(Page::Check, catalog), "an answer with no words");
        let mut tell = |edit: Edit| maker.update(edit, catalog);
        tell(Edit::AnswerSays(nth(2), "Nothing, leave".into()));
        tell(Edit::ThenAdd(nth(2), "app.leave".into()));
        tell(Edit::Act("screen.gray".into()));
        tell(Edit::Page(Page::Check));
        tell(Edit::Name("YouTube with a purpose".into()));
        tell(Edit::After(1000));
        assert_eq!(maker.page, Page::Check);

        let all: Routines = serde_json::from_str(include_str!("../tests/contrato/routines.json")).unwrap();
        let made = maker.finished(catalog, &Lists::new());
        assert_eq!(Routine { id: all.routines[0].id.clone(), rev: 4, ..made }, all.routines[0]);
    }

    #[test]
    fn an_action_is_there_once_and_its_values_stay_in_bounds() {
        let catalog = Catalog::get();
        let mut maker = Maker::new(catalog);
        for id in ["sound.volume", "ask", "sound.volume"] {
            maker.update(Edit::Act(id.into()), catalog);
        }
        assert_eq!((maker.routine.steps.len(), maker.at), (2, Some(0)));
        maker.update(Edit::Text(Spot::Do(1), "text".into(), "é".repeat(200)), catalog);
        assert_eq!(maker.routine.steps[1].str("text").unwrap().chars().count(), 120);
        maker.update(Edit::Remove(0), catalog);
        assert_eq!((maker.routine.steps[0].id.as_str(), maker.at), ("ask", None));
        // What is of something no longer there is nothing.
        maker.update(Edit::Set(Spot::Do(7), "level".into(), 3.into()), catalog);
        maker.update(Edit::ThenAdd(Answer { act: 0, param: "text".into(), nth: 0 }, "wait".into()), catalog);
    }

    #[test]
    fn a_step_of_a_newer_lume_is_kept() {
        let catalog = Catalog::get();
        let mut maker = Maker::new(catalog);
        maker.update(Edit::Set(Spot::When, "app".into(), youtube()), catalog);
        let newer = Step::new("phone.hotspot", json!({ "band": "5g" }));
        maker.routine.steps.push(newer.clone());
        assert!(maker.open(Page::Check, catalog));
        assert_eq!(maker.finished(catalog, &Lists::new()).steps, [newer]);
        // Of a trigger not chosen there is nothing to go on with.
        maker.routine.when = Step::new("", json!({}));
        assert!(!maker.ready(Page::When, catalog));
    }

    #[test]
    fn durations_are_within_the_catalogues_ends() {
        assert_eq!(durations(Some(10_000), Some(600_000), 60_000), [10_000, 30_000, 60_000, 300_000]);
        assert_eq!(durations(Some(1000), Some(60_000), 45_000), [10_000, 30_000, 45_000, 60_000]);
        assert_eq!(durations(None, Some(0), 0), [0]);
    }

    #[test]
    fn a_search_is_of_every_word() {
        assert!(matches("scr GR", &["Screen gray", "turn it"]) && matches("", &["x"]));
        assert!(!matches("screen blue", &["Screen gray"]));
    }
}
