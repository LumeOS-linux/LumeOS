// SPDX-License-Identifier: GPL-3.0-or-later
//! The models of the Gemini API that Dive can use, and how `dive.json` names them.
//!
//! A saved name is `model:effort`. Files from when Gemini ran through `agy` have `model-effort`;
//! those are understood as they are read, and the file stays as the user left it.

/// How much a model thinks before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effort {
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
}

impl Effort {
    const ALL: [Self; 5] = [Self::Minimal, Self::Low, Self::Medium, Self::High, Self::XHigh];

    /// As the API calls it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
        }
    }
}

/// A model and how hard it thinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeminiModel {
    pub id: &'static str,
    pub effort: Effort,
}

/// For one look and one plan: the least thought, so the first act comes soon.
pub const FAST: GeminiModel = GeminiModel { id: "gemini-helium", effort: Effort::Minimal };
/// For a task of many steps.
pub const DEEP: GeminiModel = GeminiModel { id: "gemini-4-neon", effort: Effort::Medium };

/// The day the prices of these models were read, at <https://aistudio.google.com/docs/pricing>.
pub const PRICES_OF: &str = "2026-12-22";

/// Every model there is a price for, with the least and the most it can think.
pub const MODELS: [(&str, Effort, Effort); 5] = [
    ("gemini-helium", Effort::Minimal, Effort::XHigh),
    ("gemini-4-hydrogen", Effort::Low, Effort::XHigh),
    ("gemini-3.5-flash-lite", Effort::Minimal, Effort::High),
    ("gemini-4-neon", Effort::Low, Effort::XHigh),
    ("gemini-4-carbon", Effort::Low, Effort::High),
];

/// What Dive wrote by itself in every file, before Helium: nobody chose it. Chosen now, Hydrogen is
/// saved as `gemini-4-hydrogen:low` and stays.
const OLD_DEFAULT: &str = "gemini-4-hydrogen-low";

/// Whether `saved` names a model that another one took the place of, which the user is told.
pub fn is_replaced(saved: &str) -> bool {
    saved.trim() == OLD_DEFAULT
}

/// What a saved name stands for. `None` when Dive does not know it: the user is told, and no other
/// model takes its place.
pub fn named(saved: &str) -> Option<GeminiModel> {
    let saved = saved.trim();
    if is_replaced(saved) {
        return Some(FAST);
    }
    let (id, effort) = saved.rsplit_once(':').or_else(|| saved.rsplit_once('-'))?;
    let effort = Effort::ALL.into_iter().find(|e| e.name() == effort)?;
    let (id, least, most) = MODELS.into_iter().find(|(known, ..)| *known == id)?;
    (least..=most).contains(&effort).then_some(GeminiModel { id, effort })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_name_gives_the_model_and_its_effort() {
        assert_eq!(named("gemini-helium:minimal"), Some(FAST));
        assert_eq!(named(" gemini-4-neon:medium "), Some(DEEP));
        assert_eq!(named("gemini-3.5-flash-lite:low"), Some(GeminiModel { id: "gemini-3.5-flash-lite", effort: Effort::Low }));
    }

    #[test]
    fn the_names_of_agy_still_work() {
        assert_eq!(named("gemini-4-neon-medium"), Some(DEEP));
        assert_eq!(named("gemini-4-carbon-high"), Some(GeminiModel { id: "gemini-4-carbon", effort: Effort::High }));
        assert_eq!(named("gemini-4-hydrogen-low"), Some(FAST), "the default of then is the default of now");
        assert_eq!(named("gemini-4-hydrogen:low").unwrap().id, "gemini-4-hydrogen", "chosen now, it is that one");
    }

    #[test]
    fn an_unknown_name_is_not_guessed() {
        for bad in ["", "gemini", "gemini-9:low", "gemini-helium", "gemini-helium:", "gemini-helium:huge", "claude-opus:low"] {
            assert_eq!(named(bad), None, "{bad}");
        }
        assert_eq!(named("gemini-4-neon:minimal"), None, "it cannot think that little");
        assert_eq!(named("gemini-4-carbon:xhigh"), None);
    }
}
