// SPDX-License-Identifier: GPL-3.0-or-later
//! Gemini as Dive uses it: the way to the service, the key, and what it cost, always together. No
//! question goes out without a look at the monthly limit, and none is left out of the count.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use lume_dive_core::Secret;
use serde_json::json;

use crate::gemini::{Fault, Gemini, Question, Took};
use crate::spend::{Lost, Month, Spend, this_month};
use crate::{gemini_key, session, trace};

/// Tokens one request of the user may take, all its looks and aims together: 25 cents or so on the
/// fast model. It bounds what a request that goes round in circles can cost.
const MOST_FOR_A_REQUEST: u64 = 150_000;

/// Clones share the connection and the count.
#[derive(Clone)]
pub struct Engine {
    gemini: Result<Gemini, Fault>,
    key_at: PathBuf,
    spend: Arc<Mutex<Spend>>,
    /// Tokens of the request that is going on. Each has its own count, for a question of the one before may
    /// end after this one began.
    taken: Arc<Mutex<Arc<AtomicU64>>>,
    /// The model that answered last, when it was not the one asked, and whether the user was told.
    instead: Arc<Mutex<(Option<&'static str>, bool)>>,
}

impl Engine {
    pub fn new() -> Self {
        let spend = Spend::load(session::gemini_spend_path(), this_month());
        Self::with(Gemini::new(), session::gemini_key_path(), spend)
    }

    fn with(gemini: Result<Gemini, Fault>, key_at: PathBuf, spend: Spend) -> Self {
        Self { gemini, key_at, spend: Arc::new(Mutex::new(spend)), taken: Arc::default(), instead: Arc::default() }
    }

    fn spend(&self) -> MutexGuard<'_, Spend> {
        self.spend.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn has_key(&self) -> bool {
        gemini_key::load(&self.key_at).is_ok()
    }

    /// Keeps `key`, or forgets the one there is.
    pub fn set_key(&self, key: Option<&Secret>) -> Result<(), String> {
        match key {
            Some(key) => gemini_key::save(&self.key_at, key),
            None => gemini_key::remove(&self.key_at),
        }
    }

    pub fn month(&self) -> Month {
        self.spend().month(this_month())
    }

    /// A request begins: it may take as much as any other.
    pub fn begin_request(&self) {
        *self.taken.lock().unwrap_or_else(PoisonError::into_inner) = Arc::default();
    }

    fn taken(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.taken.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The model that answers in place of the one that is asked.
    pub fn instead(&self) -> Option<&'static str> {
        self.instead.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// The same, once for each time it changes.
    pub fn news_of_another_model(&self) -> Option<&'static str> {
        let mut instead = self.instead.lock().unwrap_or_else(PoisonError::into_inner);
        let (Some(model), false) = *instead else { return None };
        instead.1 = true;
        Some(model)
    }

    fn answered_by(&self, asked: &'static str, instead: Option<&'static str>) {
        let mut last = self.instead.lock().unwrap_or_else(PoisonError::into_inner);
        if last.0 != instead {
            *last = (instead, false);
            if let Some(model) = instead {
                log::warn!("lume-dived: {asked} was asked and {model} answered");
                trace::emit("gemini.other_model", json!({ "asked": asked, "answered": model }));
            }
        }
    }

    pub fn count_is_lost(&self) -> bool {
        self.spend().trusted(this_month()).is_err()
    }

    /// Counts the month from nothing, when the user says so.
    pub fn start_over(&self) -> Result<(), String> {
        self.spend().start_over(this_month()).map_err(|Lost| "The count could not be saved.".into())
    }

    /// Opens the connection, when there is a key to use it with.
    pub async fn warm(&self) {
        if let Ok(gemini) = &self.gemini
            && self.has_key()
        {
            gemini.warm().await;
        }
    }

    /// Asks, unless the month or the request is spent. `month_limit` is in dollars. The question is counted also when
    /// it fails, and when the future is dropped half way.
    pub async fn ask(
        &self,
        question: &Question<'_>,
        month_limit: Option<u32>,
        time: Duration,
    ) -> Result<(String, Took), (Fault, Took)> {
        let none = |fault| (fault, Took::default());
        let taken = self.taken();
        if taken.load(Ordering::Acquire) >= MOST_FOR_A_REQUEST {
            return Err(none(Fault::TooMuch));
        }
        let gemini = self.gemini.as_ref().map_err(|fault| none(*fault))?;
        let key = gemini_key::load(&self.key_at).map_err(|why| none(Fault::Key(why)))?;
        let model = question.model.id;
        // It may go out twice.
        let most = question.most().twice();
        let reserved = self.spend().reserve(this_month(), model, most, month_limit);
        let reserved = reserved.map_err(|Lost| none(Fault::CountLost))?.ok_or(none(Fault::MonthSpent))?;
        let mut count = Count { engine: self, taken, model, reserved, took: Took::default() };
        let answer = gemini.ask(&key, question, time, &mut count.took).await;
        if answer.is_ok() {
            self.answered_by(model, count.took.instead);
        }
        answer.map(|text| (text, count.took)).map_err(|fault| (fault, count.took))
    }
}

/// Adds a question to the month when it is over, however it ended.
struct Count<'a> {
    engine: &'a Engine,
    taken: Arc<AtomicU64>,
    model: &'static str,
    reserved: u64,
    took: Took,
}

impl Drop for Count<'_> {
    fn drop(&mut self) {
        self.taken.fetch_add(self.took.most(), Ordering::AcqRel);
        let mut spend = self.engine.spend();
        spend.release(self.reserved);
        if self.took.sends > 0 {
            // Google charges for the one that answered.
            spend.add(this_month(), self.took.instead.unwrap_or(self.model), &self.took);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gemini::tests::{Does, FakeGemini, KEY, answer, answer_of};
    use crate::gemini_key::NoKey;
    use crate::spend::Room;
    use lume_dive_core::gemini::FAST;

    const TIME: Duration = Duration::from_secs(5);

    /// Dive with a key, in a folder of its own, and a service of lies.
    pub(crate) fn engine(name: &str, fake: &FakeGemini) -> (Engine, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lume-dived-engine-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        gemini_key::save(&dir.join("key"), &Secret::new(KEY)).unwrap();
        let spend = Spend::load(dir.join("spend.json"), this_month());
        (Engine::with(Ok(fake.client()), dir.join("key"), spend), dir)
    }

    async fn ask(engine: &Engine, limit: Option<u32>) -> Result<(String, Took), (Fault, Took)> {
        ask_for(engine, limit, 300_000).await
    }

    async fn ask_for(engine: &Engine, limit: Option<u32>, most_tokens: u32) -> Result<(String, Took), (Fault, Took)> {
        let shape = json!({ "type": "object" });
        let question = Question { model: FAST, rules: "", text: "x", picture: None, shape: &shape, most_tokens };
        engine.ask(&question, limit, TIME).await
    }

    #[tokio::test]
    async fn an_answer_is_added_to_the_month() {
        let fake = FakeGemini::that(vec![answer("{}")]).await;
        let (engine, dir) = engine("added", &fake);
        let (text, took) = ask(&engine, Some(20)).await.unwrap();
        assert_eq!((text.as_str(), took.sends, took.untold), ("{}", 1, 0));
        // 2,000 sent + 1,000 cached + 335 written
        assert_eq!((engine.month().cents(), engine.month().uncounted()), (1, 0));
        assert_eq!(Spend::load(dir.join("spend.json"), this_month()).month(this_month()), engine.month(), "and kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn with_the_count_lost_nothing_goes_out_even_without_a_limit() {
        let fake = FakeGemini::that(vec![answer("{}")]).await;
        let (_, dir) = engine("lost", &fake);
        std::fs::write(dir.join("spend.json"), "{").unwrap();
        let engine = Engine::with(Ok(fake.client()), dir.join("key"), Spend::load(dir.join("spend.json"), this_month()));
        for limit in [Some(20), None] {
            assert_eq!(ask(&engine, limit).await.unwrap_err(), (Fault::CountLost, Took::default()));
        }
        assert_eq!((engine.count_is_lost(), fake.questions()), (true, 0));
        engine.start_over().unwrap();
        ask(&engine, Some(20)).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn without_a_key_nothing_goes_out_and_it_says_what_is_missing() {
        let fake = FakeGemini::that(vec![]).await;
        let (engine, dir) = engine("no-key", &fake);
        gemini_key::remove(&dir.join("key")).unwrap();
        engine.warm().await;
        let (fault, took) = ask(&engine, None).await.unwrap_err();
        assert_eq!((fault, took), (Fault::Key(NoKey::Missing), Took::default()));
        assert_eq!(fault.say(), "Falta a chave do Gemini. Cole-a nos ajustes do Dive.");
        assert_eq!(fake.seen.lock().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn another_model_answers_is_charged_and_is_told_once() {
        let by = |model: &str| answer_of("{}", 1_000_000, model);
        let fake = FakeGemini::that(vec![by("gemini-helium"), by("gemini-4-neon"), by("gemini-4-neon"), by("gemini-helium-001")]).await;
        let (engine, dir) = engine("instead", &fake);
        let mut told = Vec::new();
        for _ in 0..4 {
            engine.begin_request();
            ask_for(&engine, None, 4_096).await.unwrap();
            told.push((engine.instead(), engine.news_of_another_model()));
        }
        let neon = Some("gemini-4-neon");
        assert_eq!(told, [(None, None), (neon, neon), (neon, None), (None, None)]);
        // $1.50 + $3 + $3 + $1.50 for a million tokens each
        assert_eq!(engine.month().cents(), 900);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn one_request_has_a_limit_and_the_next_begins_from_nothing() {
        let fake = FakeGemini::that(vec![answer_of("{}", 100_000, "gemini-helium"), answer_of("{}", 60_000, "gemini-helium"), answer("{}")]).await;
        let (engine, dir) = engine("budget", &fake);
        for _ in 0..2 {
            ask_for(&engine, None, 4_096).await.unwrap();
        }
        assert_eq!(ask(&engine, None).await.unwrap_err(), (Fault::TooMuch, Took::default()));
        assert_eq!(fake.questions(), 2);
        engine.begin_request();
        ask(&engine, None).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_question_of_the_request_before_takes_nothing_from_this_one() {
        let fake = FakeGemini::that(vec![Does::Nothing, answer("{}")]).await;
        let (engine, dir) = engine("late", &fake);
        engine.begin_request();
        let asking = {
            let engine = engine.clone();
            // room for an answer that alone would fill a request
            tokio::spawn(async move { ask_for(&engine, None, 200_000).await })
        };
        while fake.questions() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let before = engine.taken();
        engine.begin_request();
        asking.abort();
        let _ = asking.await;
        assert!(before.load(Ordering::Acquire) > MOST_FOR_A_REQUEST, "it counts, in its own request");
        assert_eq!(engine.taken().load(Ordering::Acquire), 0);
        ask(&engine, None).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_question_turned_down_leaves_the_month_as_it_was() {
        let refuse = || Does::Refuse(429, json!({ "error": { "code": "rate_limit_exceeded" } }).to_string());
        let fake = FakeGemini::that((0..20).map(|_| refuse()).chain([answer("{}")]).collect()).await;
        let (engine, dir) = engine("refused", &fake);
        for _ in 0..20 {
            assert_eq!(ask(&engine, Some(5)).await.unwrap_err().0, Fault::Limit);
        }
        assert_eq!((engine.month().cents(), engine.month().uncounted()), (0, 0));
        ask(&engine, Some(5)).await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_question_that_was_dropped_counts_at_its_worst_and_can_fill_the_month() {
        let fake = FakeGemini::that(vec![Does::Nothing]).await;
        let (engine, dir) = engine("dropped", &fake);
        let asking = {
            let engine = engine.clone();
            tokio::spawn(async move { ask(&engine, Some(5)).await })
        };
        for _ in 0..400 {
            if fake.questions() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // up to 300,000 tokens of answer at $7.50 a million, twice: $4.50 of the $5
        assert_eq!(ask_for(&engine, Some(5), 100_000).await.unwrap_err(), (Fault::MonthSpent, Took::default()), "two at once");
        asking.abort();
        let _ = asking.await;
        // one send of them, $2.25
        assert_eq!((engine.month().cents(), engine.month().uncounted()), (0, 1));
        assert_eq!(engine.month().room(Some(2)), Room::Full);
        engine.begin_request();
        assert_eq!(ask(&engine, Some(5)).await.unwrap_err(), (Fault::MonthSpent, Took::default()));
        assert_eq!(fake.questions(), 1, "nothing more goes out");
        let _ = std::fs::remove_dir_all(dir);
    }
}
