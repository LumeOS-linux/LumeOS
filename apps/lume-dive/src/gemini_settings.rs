// SPDX-License-Identifier: GPL-3.0-or-later
//! The part of the settings that belongs to the Gemini API: its key, its models and what it cost.
//!
//! The key only goes in. The daemon never gives it back, and what is typed here is dropped as soon
//! as it is sent.

use cosmic::Element;
use cosmic::iced::widget::{column, row, text};
use cosmic::iced::{Alignment, Color, Length};
use cosmic::widget::text_input;
use lume_dive_core::config::DiveConfig;
use lume_dive_core::gemini::{self, Effort, GeminiModel};
use lume_dive_core::protocol::DiveStatus;

use crate::{Msg, chip, glass_input_style, section_label};

/// What the models offered are called; the saved names are in `lume_dive_core::gemini`.
pub const FAST_MODELS: &[(&str, &str)] = &[
    ("Helium Minimal", "gemini-helium:minimal"),
    ("Hydrogen Low", "gemini-4-hydrogen:low"),
    ("Flash-Lite", "gemini-3.5-flash-lite:minimal"),
];
pub const DEEP_MODELS: &[(&str, &str)] = &[
    ("Neon Med", "gemini-4-neon:medium"),
    ("Neon High", "gemini-4-neon:high"),
    ("Carbon Med", "gemini-4-carbon:medium"),
];
const LIMITS: &[(&str, Option<u32>)] =
    &[("$5", Some(5)), ("$20", Some(20)), ("$50", Some(50)), ("$100", Some(100)), ("No limit", None)];

/// Whether the choice `offered` is the one that runs, whatever the file calls it.
pub fn runs(offered: &str, running: Result<GeminiModel, &str>) -> bool {
    running.is_ok_and(|model| gemini::named(offered) == Some(model))
}

fn called(model: GeminiModel) -> String {
    let name = match model.id {
        "gemini-helium" => "Helium",
        "gemini-4-hydrogen" => "Hydrogen",
        "gemini-3.5-flash-lite" => "Flash-Lite",
        "gemini-4-neon" => "Neon",
        "gemini-4-carbon" => "Carbon",
        other => other,
    };
    let effort = match model.effort {
        Effort::Minimal => "Minimal",
        Effort::Low => "Low",
        Effort::Medium => "Medium",
        Effort::High => "High",
        Effort::XHigh => "Extra High",
    };
    format!("{name} {effort}")
}

/// What runs, and where the file says something else.
fn models_line(config: &DiveConfig, status: &DiveStatus) -> String {
    let (fast, deep) = (config.gemini(false), config.gemini(true));
    let shown = |model: Result<GeminiModel, &str>| match model {
        Ok(model) => called(model),
        Err(name) => format!("\"{}\" is unknown, choose one", name.chars().take(40).collect::<String>()),
    };
    let mut line = format!("In use: {} (fast), {} (deep).", shown(fast), shown(deep));
    for (saved, model) in [(&config.gemini_model, fast), (&config.gemini_smart_model, deep)] {
        if let (Some(saved), Ok(model)) = (saved, model)
            && gemini::is_replaced(saved)
        {
            line.push_str(&format!(" dive.json says {}; {} took its place.", saved.trim(), called(model)));
        }
    }
    if let Some(model) = &status.gemini_instead {
        line.push_str(&format!(" Google last answered with {model}."));
    }
    line
}

fn dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

fn spent_line(status: &DiveStatus, config: &DiveConfig) -> String {
    if status.gemini_count_lost {
        return "The count of this month was lost, so Gemini is stopped. See the cost at Google, then start over.".into();
    }
    let least = if status.gemini_uncounted > 0 { "at least " } else { "" };
    let limit = config.gemini_month_limit.map(|limit| format!(" of ${limit}")).unwrap_or_default();
    format!("Spent this month: {least}{}{limit} (estimate, prices of {})", dollars(status.gemini_spent_cents), gemini::PRICES_OF)
}

fn limit_line(config: &DiveConfig) -> String {
    let certain = "Only a limit set at Google is certain.";
    match config.gemini_month_limit {
        Some(limit) => format!("Gemini stops at ${limit} a month. Heavy use can reach it early. {certain}"),
        None => format!("Dive will not stop Gemini. {certain}"),
    }
}

fn small<'a>(words: String) -> Element<'a, Msg> {
    let muted = Color::from_rgba(0.74, 0.80, 0.88, 0.78);
    text(words).size(11.5).class(cosmic::theme::Text::Color(muted)).into()
}

/// What a note is about, so that it stands next to what was pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
    Key,
    Count,
}

pub fn note_on(about: About, note: Option<&(About, String)>) -> Option<&str> {
    note.filter(|(of, _)| *of == about).map(|(_, words)| words.as_str())
}

/// `note` is what became of the last thing done here.
pub fn view<'a>(config: &DiveConfig, status: &DiveStatus, typed: &'a str, note: Option<&(About, String)>) -> Element<'a, Msg> {
    let ask = if status.gemini_ready { "A key is saved. Paste to replace it" } else { "Paste your Gemini API key" };
    let mut key = row![
        section_label("Gemini key"),
        text_input(ask, typed)
            .password()
            .on_input(|typed| Msg::GeminiKeyTyped(lume_dive_core::Secret::new(typed)))
            .on_submit(|_| Msg::SaveGeminiKey)
            .style(glass_input_style())
            .padding([5, 9])
            .size(12.0)
            .width(Length::Fill),
        chip("Save", !typed.trim().is_empty(), Msg::SaveGeminiKey),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    if status.gemini_ready {
        key = key.push(chip("Remove", false, Msg::RemoveGeminiKey));
    }
    let mut limits = row![section_label("Limit")].spacing(6).align_y(Alignment::Center);
    for &(label, limit) in LIMITS {
        limits = limits.push(chip(label, config.gemini_month_limit == limit, Msg::SelectGeminiLimit(limit)));
    }
    let start_over = status.gemini_count_lost.then(|| chip("Start over", false, Msg::RestartGeminiCount));
    column![small(models_line(config, status)), key]
        .push_maybe(note_on(About::Key, note).map(|note| small(note.to_string())))
        .push(limits)
        .push(small(spent_line(status, config)))
        .push_maybe(start_over)
        .push_maybe(note_on(About::Count, note).map(|note| small(note.to_string())))
        .push(small(limit_line(config)))
        .spacing(6)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(fast: &str) -> DiveConfig {
        DiveConfig { gemini_model: Some(fast.into()), ..DiveConfig::default() }
    }

    #[test]
    fn the_model_that_runs_is_shown_and_a_replaced_one_is_told() {
        let old = with("gemini-4-hydrogen-low");
        assert_eq!(
            models_line(&old, &DiveStatus::default()),
            "In use: Helium Minimal (fast), Neon Medium (deep). dive.json says gemini-4-hydrogen-low; Helium Minimal took its place."
        );
        assert!(runs("gemini-helium:minimal", old.gemini(false)), "the one that runs is the one that is lit");
        assert!(!runs("gemini-4-hydrogen:low", old.gemini(false)));
        assert_eq!(models_line(&DiveConfig::default(), &DiveStatus::default()), "In use: Helium Minimal (fast), Neon Medium (deep).");
        let unknown = with("gemini-9:low");
        assert!(models_line(&unknown, &DiveStatus::default()).contains("\"gemini-9:low\" is unknown, choose one"));
        assert!(!FAST_MODELS.iter().any(|(_, id)| runs(id, unknown.gemini(false))));
    }

    #[test]
    fn a_model_google_put_in_place_is_shown() {
        let status = DiveStatus { gemini_instead: Some("gemini-4-neon".into()), ..DiveStatus::default() };
        assert!(models_line(&DiveConfig::default(), &status).ends_with(" Google last answered with gemini-4-neon."));
    }

    #[test]
    fn hydrogen_chosen_here_stays_hydrogen() {
        let (_, id) = FAST_MODELS.iter().find(|(label, _)| label.starts_with("Hydrogen")).unwrap();
        let chosen = with(id);
        let again: DiveConfig = serde_json::from_str(&serde_json::to_string(&chosen).unwrap()).unwrap();
        assert_eq!(models_line(&again, &DiveStatus::default()), "In use: Hydrogen Low (fast), Neon Medium (deep).");
        assert!(runs(id, again.gemini(false)));
    }

    #[test]
    fn every_model_offered_is_one_dive_knows() {
        for (label, id) in FAST_MODELS.iter().chain(DEEP_MODELS) {
            assert!(gemini::named(id).is_some() && !gemini::is_replaced(id), "{label}");
        }
    }

    #[test]
    fn what_was_spent_is_an_estimate_and_never_says_more_than_it_knows() {
        let status = |gemini_spent_cents, gemini_uncounted| DiveStatus { gemini_spent_cents, gemini_uncounted, ..DiveStatus::default() };
        let none = DiveConfig { gemini_month_limit: None, ..DiveConfig::default() };
        assert_eq!(spent_line(&status(305, 0), &none), "Spent this month: $3.05 (estimate, prices of 2026-12-22)");
        let lost = DiveStatus { gemini_count_lost: true, ..status(0, 0) };
        assert!(spent_line(&lost, &none).contains("lost") && !spent_line(&lost, &none).contains('$'), "no zero is shown");
        assert_eq!(spent_line(&status(320, 2), &DiveConfig::default()), "Spent this month: at least $3.20 of $20 (estimate, prices of 2026-12-22)");
        for config in [DiveConfig::default(), DiveConfig { gemini_month_limit: None, ..DiveConfig::default() }] {
            assert!(limit_line(&config).contains("Only a limit set at Google is certain."));
        }
        assert!(limit_line(&DiveConfig::default()).starts_with("Gemini stops at $20 a month."));
    }
}
