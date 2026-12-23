// SPDX-License-Identifier: GPL-3.0-only
//! Relative and full modification dates in local time, Nautilus-style, in
//! the language of the interface (LC_ALL, then LC_MESSAGES, then LANG):
//! Portuguese for `pt*`, English otherwise. `LC_TIME` says how a date is
//! written, not which language its words are in: a session in English with
//! Brazilian formats reads "Yesterday", not "Ontem".
//!
//! Dates are formatted once per scan relative to the scan instant (no periodic
//! timers); the list's Modified column displays [`relative`] and its hover
//! tooltip displays [`full`].

use std::sync::OnceLock;
use std::time::SystemTime;

use chrono::{DateTime, Datelike, Local, NaiveDateTime, Timelike};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    En,
    Pt,
}

/// The interface's language, read once.
fn lang() -> Lang {
    static LANG: OnceLock<Lang> = OnceLock::new();
    *LANG.get_or_init(|| lang_of(|key| std::env::var(key).ok()))
}

/// The language of the messages' locale: the first of these set and not empty.
fn lang_of(var: impl Fn(&str) -> Option<String>) -> Lang {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(var)
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    if locale.starts_with("pt") { Lang::Pt } else { Lang::En }
}

const MONTHS_EN: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
const MONTHS_PT: [&str; 12] = [
    "janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro", "novembro",
    "dezembro",
];
const WEEKDAYS_EN: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const WEEKDAYS_PT: [&str; 7] =
    ["segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado", "domingo"];

/// Formats `modified` relative to `now` in the local timezone (24-hour clock):
/// `Today, 01:22` / `Hoje, 01:22`, `Yesterday, 18:23` / `Ontem, 18:23`,
/// `3 days ago` / `Há 3 dias`, `Last week` / `Semana passada`,
/// `2 weeks ago` / `Há 2 semanas`, `Last month` / `Mês passado`,
/// `2 months ago` / `Há 2 meses`, `Last year` / `Ano passado`,
/// `3 years ago` / `Há 3 anos`. A future time (skewed clock) gets the date.
pub fn relative(modified: SystemTime, now: SystemTime) -> String {
    let modified = DateTime::<Local>::from(modified).naive_local();
    let now = DateTime::<Local>::from(now).naive_local();
    relative_in(lang(), modified, now)
}

/// The full local date and time, for tooltips:
/// `Thursday, 11 December 2026, 01:22` / `quinta-feira, 11 de dezembro de 2026, 01:22`.
pub fn full(modified: SystemTime) -> String {
    full_in(lang(), DateTime::<Local>::from(modified).naive_local())
}

/// The local date and time without the weekday, to tell two files apart:
/// `11 December 2026, 01:22` / `11 de dezembro de 2026, 01:22`.
pub fn day_and_time(modified: SystemTime) -> String {
    day_and_time_in(lang(), DateTime::<Local>::from(modified).naive_local())
}

fn hm(t: NaiveDateTime) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

fn full_in(lang: Lang, t: NaiveDateTime) -> String {
    let wd = t.weekday().num_days_from_monday() as usize;
    let day = match lang {
        Lang::En => WEEKDAYS_EN[wd],
        Lang::Pt => WEEKDAYS_PT[wd],
    };
    format!("{day}, {}", day_and_time_in(lang, t))
}

fn day_and_time_in(lang: Lang, t: NaiveDateTime) -> String {
    let m = t.month0() as usize;
    match lang {
        Lang::En => format!("{} {} {}, {}", t.day(), MONTHS_EN[m], t.year(), hm(t)),
        Lang::Pt => format!("{} de {} de {}, {}", t.day(), MONTHS_PT[m], t.year(), hm(t)),
    }
}

#[cfg(test)]
fn relative_naive(modified: NaiveDateTime, now: NaiveDateTime) -> String {
    relative_in(Lang::En, modified, now)
}

/// Nautilus's short date (nautilus-date-utilities.c, `date_to_str`): ICU's
/// long relative format over whole local days, in days under 7, weeks under
/// 31, months (30.4 days) under 365, else years (365.25 days), each count
/// truncated; today and yesterday (and tomorrow) carry the time.
fn relative_in(lang: Lang, modified: NaiveDateTime, now: NaiveDateTime) -> String {
    let days = (now.date() - modified.date()).num_days();
    let pt = lang == Lang::Pt;
    let (n, unit) = if days < 7 {
        (days, Unit::Day)
    } else if days < 31 {
        (days / 7, Unit::Week)
    } else if days < 365 {
        ((days as f64 / 30.4) as i64, Unit::Month)
    } else {
        ((days as f64 / 365.25) as i64, Unit::Year)
    };
    let words = icu_relative(pt, n, unit);
    let mut words = capitalize(&words);
    if days.abs() < 2 {
        words = format!("{words}, {}", hm(modified));
    }
    words
}

#[derive(Clone, Copy)]
enum Unit {
    Day,
    Week,
    Month,
    Year,
}

/// ICU's `ureldatefmt_format` (UDAT_STYLE_LONG) for `n` units in the past
/// (negative: the future), Portuguese or English.
fn icu_relative(pt: bool, n: i64, unit: Unit) -> String {
    let (one_pt, many_pt, one_en, many_en) = match unit {
        Unit::Day => ("dia", "dias", "day", "days"),
        Unit::Week => ("semana", "semanas", "week", "weeks"),
        Unit::Month => ("mês", "meses", "month", "months"),
        Unit::Year => ("ano", "anos", "year", "years"),
    };
    let named = match (unit, n) {
        (Unit::Day, 0) => Some(("hoje", "today")),
        (Unit::Day, 1) => Some(("ontem", "yesterday")),
        (Unit::Day, -1) => Some(("amanhã", "tomorrow")),
        (Unit::Week, 0) => Some(("esta semana", "this week")),
        (Unit::Week, 1) => Some(("semana passada", "last week")),
        (Unit::Month, 0) => Some(("este mês", "this month")),
        (Unit::Month, 1) => Some(("mês passado", "last month")),
        (Unit::Year, 0) => Some(("este ano", "this year")),
        (Unit::Year, 1) => Some(("ano passado", "last year")),
        _ => None,
    };
    if let Some((p, e)) = named {
        return (if pt { p } else { e }).to_string();
    }
    let k = n.abs();
    let (w_pt, w_en) = if k == 1 { (one_pt, one_en) } else { (many_pt, many_en) };
    match (pt, n > 0) {
        (true, true) => format!("há {k} {w_pt}"),
        (true, false) => format!("em {k} {w_pt}"),
        (false, true) => format!("{k} {w_en} ago"),
        (false, false) => format!("in {k} {w_en}"),
    }
}

/// ICU's capitalization for the beginning of a sentence.
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {

    use chrono::{NaiveDate, NaiveDateTime};

    use super::*;

    fn dt(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d)
            .expect("valid test date")
            .and_hms_opt(hh, mm, ss)
            .expect("valid test time")
    }

    fn pt(modified: NaiveDateTime, now: NaiveDateTime) -> String {
        relative_in(Lang::Pt, modified, now)
    }

    fn lang_with(vars: &[(&str, &str)]) -> Lang {
        lang_of(|key| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
    }

    #[test]
    fn the_words_follow_the_interface_not_the_time_format() {
        assert_eq!(lang_with(&[("LANG", "en_GB.UTF-8"), ("LC_TIME", "pt_BR.UTF-8")]), Lang::En);
        assert_eq!(lang_with(&[("LANG", "pt_BR.UTF-8"), ("LC_TIME", "en_GB.UTF-8")]), Lang::Pt);
        assert_eq!(lang_with(&[("LANG", "en_GB.UTF-8"), ("LC_MESSAGES", "pt_BR.UTF-8")]), Lang::Pt);
        assert_eq!(lang_with(&[("LANG", "pt_BR.UTF-8"), ("LC_ALL", "C.UTF-8")]), Lang::En);
        assert_eq!(lang_with(&[("LANG", "pt_BR.UTF-8"), ("LC_ALL", "")]), Lang::Pt);
        assert_eq!(lang_with(&[]), Lang::En);
    }

    #[test]
    fn today_yesterday_and_days() {
        let now = dt(2026, 12, 11, 10, 23, 0);
        assert_eq!(relative_naive(dt(2026, 12, 11, 1, 22, 0), now), "Today, 01:22");
        assert_eq!(pt(dt(2026, 12, 11, 1, 22, 0), now), "Hoje, 01:22");
        // 10 minutes earlier, across midnight: yesterday.
        assert_eq!(pt(dt(2026, 12, 10, 23, 55, 0), dt(2026, 12, 11, 0, 5, 0)), "Ontem, 23:55");
        assert_eq!(relative_naive(dt(2026, 12, 10, 18, 23, 0), now), "Yesterday, 18:23");
        assert_eq!(pt(dt(2026, 12, 9, 23, 59, 0), now), "Há 2 dias");
        assert_eq!(relative_naive(dt(2026, 12, 5, 0, 0, 0), now), "6 days ago");
        assert_eq!(pt(dt(2026, 12, 12, 9, 0, 0), now), "Amanhã, 09:00");
    }

    #[test]
    fn a_date_in_full_and_without_its_weekday() {
        let t = dt(2026, 12, 11, 1, 22, 0);
        assert_eq!(full_in(Lang::En, t), "Friday, 11 December 2026, 01:22");
        assert_eq!(full_in(Lang::Pt, t), "sexta-feira, 11 de dezembro de 2026, 01:22");
        assert_eq!(day_and_time_in(Lang::En, t), "11 December 2026, 01:22");
        assert_eq!(day_and_time_in(Lang::Pt, t), "11 de dezembro de 2026, 01:22");
    }

    #[test]
    fn weeks_months_and_years_truncate_as_nautilus() {
        let now = dt(2026, 12, 11, 10, 0, 0);
        assert_eq!(pt(dt(2026, 12, 4, 0, 0, 0), now), "Semana passada"); // 7 days
        assert_eq!(pt(dt(2026, 11, 28, 0, 0, 0), now), "Semana passada"); // 13 days
        assert_eq!(pt(dt(2026, 11, 27, 0, 0, 0), now), "Há 2 semanas"); // 14 days
        assert_eq!(pt(dt(2026, 11, 13, 0, 0, 0), now), "Há 4 semanas"); // 28 days
        assert_eq!(pt(dt(2026, 11, 11, 0, 0, 0), now), "Há 4 semanas"); // 30 days
        assert_eq!(pt(dt(2026, 11, 10, 0, 0, 0), now), "Mês passado"); // 31 days
        assert_eq!(pt(dt(2026, 10, 12, 0, 0, 0), now), "Mês passado"); // 60 days: 1.97
        assert_eq!(pt(dt(2026, 10, 11, 0, 0, 0), now), "Há 2 meses"); // 61 days
        assert_eq!(pt(dt(2025, 12, 12, 0, 0, 0), now), "Há 11 meses"); // 364 days
        // 365 days is 0.999 years: ICU's "this year", as Nautilus shows it.
        assert_eq!(pt(dt(2025, 12, 11, 0, 0, 0), now), "Este ano");
        assert_eq!(relative_naive(dt(2025, 12, 10, 0, 0, 0), now), "Last year");
        assert_eq!(pt(dt(2024, 12, 10, 0, 0, 0), now), "Há 2 anos");
    }
}
