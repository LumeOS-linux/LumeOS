// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Gemini API cost this month, as an estimate: the tokens Google counted times the prices
//! below. The bill of Google is the one that counts, and only the limit set there is certain.
//!
//! The file holds numbers and nothing else: no question, no answer, no model name, no key.

use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::gemini::{Tokens, Took};

/// The day the prices were read, at <https://aistudio.google.com/docs/pricing>.
pub const PRICES_OF: &str = "2026-12-22";

/// Billionths of a dollar for one token.
struct Price {
    model: &'static str,
    sent: u64,
    cached: u64,
    /// The thought is charged as answer.
    answer: u64,
}

const PRICES: [Price; 5] = [
    Price { model: "gemini-helium", sent: 1_500, cached: 75, answer: 7_500 },
    Price { model: "gemini-4-hydrogen", sent: 1_500, cached: 75, answer: 7_500 },
    Price { model: "gemini-3.5-flash-lite", sent: 300, cached: 30, answer: 2_500 },
    Price { model: "gemini-4-neon", sent: 3_000, cached: 150, answer: 15_000 },
    Price { model: "gemini-4-carbon", sent: 4_000, cached: 200, answer: 20_000 },
];

const DOLLAR: u64 = 1_000_000_000;
/// The user is told from this part of the limit on.
const NEAR_PERCENT: u64 = 80;

/// Billionths of a dollar. A model without a price counts as the dearest.
fn cost(model: &str, tokens: Tokens) -> u64 {
    let price = PRICES.iter().find(|p| p.model == model).unwrap_or(&PRICES[PRICES.len() - 1]);
    let cached = tokens.cached.min(tokens.sent);
    let part = |count: u64, each: u64| count.saturating_mul(each);
    part(tokens.sent - cached, price.sent)
        .saturating_add(part(cached, price.cached))
        .saturating_add(part(tokens.answer.saturating_add(tokens.thought), price.answer))
}

/// A month so far. In the file, `month` is a number like 202612.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Month {
    month: u32,
    nanodollars: u64,
    asked: u64,
    /// Questions Google never told the tokens of, cut off or failed. It may charge them, so with one
    /// of these the sum is the least it can be.
    uncounted: u64,
    /// The most those can have cost.
    uncounted_nanodollars: u64,
}

/// The month it is here, like 202612.
pub fn this_month() -> u32 {
    use chrono::Datelike;
    let today = chrono::Local::now();
    u32::try_from(today.year()).unwrap_or_default() * 100 + today.month()
}

/// Whether there is room for one more question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Free,
    Near,
    Full,
}

impl Month {
    /// What is known. With `uncounted` questions it is "at least" this.
    pub fn cents(&self) -> u64 {
        // Rounded up: an estimate that says less than it is helps nobody.
        self.nanodollars.div_ceil(DOLLAR / 100)
    }

    pub fn uncounted(&self) -> u64 {
        self.uncounted
    }

    /// `limit` in dollars; none is no limit of ours. What Google never told counts as the most it can
    /// be, so this stops early and not late.
    pub fn room(&self, limit: Option<u32>) -> Room {
        let Some(limit) = limit else { return Room::Free };
        let limit = u64::from(limit) * DOLLAR;
        let spent = self.nanodollars.saturating_add(self.uncounted_nanodollars);
        if spent >= limit {
            Room::Full
        } else if spent >= limit / 100 * NEAR_PERCENT {
            Room::Near
        } else {
            Room::Free
        }
    }
}

pub struct Spend {
    path: PathBuf,
    now: Month,
}

impl Spend {
    pub fn load(path: PathBuf, month: u32) -> Self {
        let now = match fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|_| {
                log::warn!("lume-dived: the Gemini spend file cannot be read; counting from zero");
                Month::default()
            }),
            Err(_) => Month::default(),
        };
        let mut spend = Self { path, now };
        spend.month(month);
        spend
    }

    /// This month so far; a new month starts from nothing.
    pub fn month(&mut self, month: u32) -> Month {
        // A clock set back does not wipe what was spent.
        if month > self.now.month {
            self.now = Month { month, ..Month::default() };
        }
        self.now
    }

    pub fn add(&mut self, month: u32, model: &str, took: &Took) -> Month {
        self.month(month);
        self.now.asked += u64::from(took.sends);
        self.now.uncounted += u64::from(took.untold);
        self.now.nanodollars = self.now.nanodollars.saturating_add(cost(model, took.tokens));
        self.now.uncounted_nanodollars = self.now.uncounted_nanodollars.saturating_add(cost(model, took.untold_most));
        if let Err(e) = write(&self.path, &self.now) {
            log::warn!("lume-dived: cannot keep the Gemini spend: {}", e.kind());
        }
        self.now
    }
}

fn write(path: &Path, month: &Month) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    let new = path.with_extension("json.new");
    match fs::remove_file(&new) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    file.write_all(&serde_json::to_vec(month)?)?;
    fs::rename(&new, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: Tokens = Tokens { sent: 3_000, cached: 0, answer: 100, thought: 200 };

    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-dived-spend-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("spend.json")
    }

    #[test]
    fn a_question_costs_what_the_price_list_says() {
        // 3,000 x $1.50/M + 300 x $7.50/M = $0.00675
        assert_eq!(cost("gemini-helium", SIMPLE), 6_750_000);
        // 1,000 of them from the cache, at $0.075/M
        assert_eq!(cost("gemini-helium", Tokens { cached: 1_000, ..SIMPLE }), 5_325_000);
        // 260,000 x $3/M + 10,000 x $15/M = $0.93
        assert_eq!(cost("gemini-4-neon", Tokens { sent: 260_000, answer: 10_000, ..Tokens::default() }), 930_000_000);
        assert_eq!(cost("something new", SIMPLE), cost("gemini-4-carbon", SIMPLE), "never less than it may be");
        assert!(PRICES.iter().all(|p| cost(p.model, SIMPLE) <= cost("something new", SIMPLE)));
        for (id, ..) in lume_dive_core::gemini::MODELS {
            assert!(PRICES.iter().any(|p| p.model == id), "{id} has a price");
        }
    }

    #[test]
    fn the_month_is_kept_and_a_new_one_starts_from_nothing() {
        let path = file("month");
        let mut spend = Spend::load(path.clone(), 202_612);
        for _ in 0..3 {
            spend.add(202_612, "gemini-helium", &Took { sends: 1, tokens: SIMPLE, ..Took::default() });
        }
        spend.add(202_612, "gemini-helium", &Took { sends: 1, untold: 1, untold_most: SIMPLE, ..Took::default() });
        let kept = Spend::load(path.clone(), 202_612).now;
        assert_eq!((kept.nanodollars, kept.asked, kept.uncounted()), (20_250_000, 4, 1));
        assert_eq!(kept.uncounted_nanodollars, 6_750_000);
        assert!((202_600..210_000).contains(&this_month()));
        assert_eq!(kept.cents(), 3, "rounded up");
        assert_eq!(spend.month(202_611), kept, "a clock set back wipes nothing");
        assert_eq!(spend.month(202_701), Month { month: 202_701, ..Month::default() });
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_file_has_only_numbers_and_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = file("numbers");
        Spend::load(path.clone(), 202_612).add(202_612, "gemini-helium", &Took { sends: 1, tokens: SIMPLE, ..Took::default() });
        let kept: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(kept.as_object().unwrap().values().all(serde_json::Value::is_u64), "{kept}");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        fs::write(&path, "{ not json").unwrap();
        assert_eq!(Spend::load(path.clone(), 202_612).now.nanodollars, 0);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn it_warns_near_the_limit_and_stops_at_it() {
        let at = |nanodollars| Month { nanodollars, ..Month::default() };
        assert_eq!(at(15 * DOLLAR).room(Some(20)), Room::Free);
        assert_eq!(at(16 * DOLLAR).room(Some(20)), Room::Near);
        assert_eq!(at(20 * DOLLAR - 1).room(Some(20)), Room::Near);
        assert_eq!(at(20 * DOLLAR).room(Some(20)), Room::Full);
        assert_eq!(at(0).room(Some(0)), Room::Full, "zero means nothing at all");
        assert_eq!(at(900 * DOLLAR).room(None), Room::Free);
        let unsure = Month { uncounted: 1, uncounted_nanodollars: 6 * DOLLAR, ..at(14 * DOLLAR) };
        assert_eq!((unsure.room(Some(20)), unsure.cents()), (Room::Full, 1_400), "the limit takes the worst, the user reads what is known");
    }
}
