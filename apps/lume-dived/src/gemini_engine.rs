// SPDX-License-Identifier: GPL-3.0-or-later
//! Gemini as Dive uses it: the way to the service, the key, and what it cost, always together. No
//! question goes out without a look at the monthly limit, and none is left out of the count.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use lume_dive_core::Secret;

use crate::gemini::{Fault, Gemini, Question, Took};
use crate::spend::{Lost, Month, Room, Spend, this_month};
use crate::{gemini_key, session};

/// Clones share the connection and the count.
#[derive(Clone)]
pub struct Engine {
    gemini: Result<Gemini, Fault>,
    key_at: PathBuf,
    spend: Arc<Mutex<Spend>>,
}

impl Engine {
    pub fn new() -> Self {
        let spend = Spend::load(session::gemini_spend_path(), this_month());
        Self::with(Gemini::new(), session::gemini_key_path(), spend)
    }

    fn with(gemini: Result<Gemini, Fault>, key_at: PathBuf, spend: Spend) -> Self {
        Self { gemini, key_at, spend: Arc::new(Mutex::new(spend)) }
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

    /// Asks, unless the month is spent. `month_limit` is in dollars. The question is counted also when
    /// it fails, and when the future is dropped half way.
    pub async fn ask(
        &self,
        question: &Question<'_>,
        month_limit: Option<u32>,
        time: Duration,
    ) -> Result<(String, Took), (Fault, Took)> {
        let none = |fault| (fault, Took::default());
        let month = self.spend().trusted(this_month()).map_err(|Lost| none(Fault::CountLost))?;
        if month.room(month_limit) == Room::Full {
            return Err(none(Fault::MonthSpent));
        }
        let gemini = self.gemini.as_ref().map_err(|fault| none(*fault))?;
        let key = gemini_key::load(&self.key_at).map_err(|why| none(Fault::Key(why)))?;
        let mut count = Count { engine: self, model: question.model.id, took: Took::default() };
        let answer = gemini.ask(&key, question, time, &mut count.took).await;
        answer.map(|text| (text, count.took)).map_err(|fault| (fault, count.took))
    }
}

/// Adds a question to the month when it is over, however it ended.
struct Count<'a> {
    engine: &'a Engine,
    model: &'static str,
    took: Took,
}

impl Drop for Count<'_> {
    fn drop(&mut self) {
        if self.took.sends > 0 {
            self.engine.spend().add(this_month(), self.model, &self.took);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gemini::tests::{Does, FakeGemini, KEY, answer};
    use crate::gemini_key::NoKey;
    use lume_dive_core::gemini::FAST;
    use serde_json::json;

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
        let shape = json!({ "type": "object" });
        let question = Question { model: FAST, rules: "", text: "x", picture: None, shape: &shape, most_tokens: 1_000_000 };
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
        asking.abort();
        let _ = asking.await;
        // up to a million tokens of answer, at $7.50 a million
        assert_eq!((engine.month().cents(), engine.month().uncounted()), (0, 1));
        assert_eq!(ask(&engine, Some(5)).await.unwrap_err(), (Fault::MonthSpent, Took::default()));
        assert_eq!(fake.questions(), 1, "nothing more goes out");
        assert_eq!(engine.month().room(Some(20)), Room::Free);
        let _ = std::fs::remove_dir_all(dir);
    }
}
