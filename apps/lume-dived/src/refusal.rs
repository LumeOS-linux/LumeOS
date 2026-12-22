// SPDX-License-Identifier: GPL-3.0-or-later
//! Why `claude` turned a question down for the account, in the user's words. Only the time it gives is
//! read: nothing it wrote is repeated.

use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike};

/// Goes before what `claude` said when an aim failed for the account: no other try helps.
pub const NO_ACCOUNT: &str = "Claude did not take the question: ";

/// What to do about it: the account of the Dive may be in a folder of its own, where a plain `claude` of the
/// user does not go.
fn no_login() -> String {
    let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    format!("o Claude do Dive está sem conta. Para entrar, rode no terminal: {}", sign_in(set("CLAUDE_CONFIG_DIR"), set("HOME")))
}

/// The folder of an account that only the Dive uses, and the command that comes with it.
const OWN_FOLDER: &str = "~/.local/share/lumeos/dive-claude";
const OWN_COMMAND: &str = "lume-dive-login";

fn sign_in(folder: Option<String>, home: Option<String>) -> String {
    let Some(folder) = folder else { return "claude auth login".into() };
    let folder = home.and_then(|home| folder.strip_prefix(&format!("{home}/")).map(|rest| format!("~/{rest}"))).unwrap_or(folder);
    if folder.trim_end_matches('/') == OWN_FOLDER {
        return OWN_COMMAND.into();
    }
    format!("CLAUDE_CONFIG_DIR={folder} claude auth login")
}

/// `None` when it is not about the account.
pub fn of_the_account(error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    if lower.contains("limit") {
        Some(back_at(error).map_or_else(
            || "o limite de uso do Claude acabou por enquanto".into(),
            |when| format!("o limite de uso do Claude acabou; volta {when}"),
        ))
    } else if ["login", "logged in", "api key", "authentic"].iter().any(|word| lower.contains(word)) {
        Some(no_login())
    } else {
        None
    }
}

/// When the limit is over: "em 28/12, à 1h", or "à 1h" when it gives no day, for it is the next one.
fn back_at(error: &str) -> Option<String> {
    // The old way: "Claude AI usage limit reached|1766894400".
    if let Some((_, epoch)) = error.split_once("reached|") {
        let end = epoch.find(|c: char| !c.is_ascii_digit()).unwrap_or(epoch.len());
        let at = DateTime::from_timestamp(epoch[..end].parse().ok()?, 0)?.with_timezone(&Local);
        return Some(format!("em {:02}/{:02}, {}", at.day(), at.month(), hour_in_words(at.hour(), at.minute())));
    }
    let lower = error.to_lowercase();
    // "resets Dec 28, 1am (America/Sao_Paulo)"
    let when = lower.split_once("resets ")?.1;
    let when = when.split(['(', '\n', '·', '∙']).next()?.trim().trim_end_matches('.');
    let mut words = when.split([' ', ',']).filter(|word| !word.is_empty() && !["at", "on"].contains(word)).peekable();
    let Some(month) = words.peek().and_then(|word| month_of(word)) else {
        let hour = clock(&words.collect::<String>())?;
        return Some(hour);
    };
    words.next();
    let day: u32 = words.next()?.parse().ok()?;
    let mut rest: Vec<&str> = words.collect();
    // A year that is not this one is written too.
    if rest.first().is_some_and(|word| word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit())) {
        rest.remove(0);
    }
    // Any leap year: only the 29th of February needs one.
    NaiveDate::from_ymd_opt(2024, month, day)?;
    let hour = clock(&rest.concat())?;
    Some(format!("em {day:02}/{month:02}, {hour}"))
}

fn month_of(word: &str) -> Option<u32> {
    const MONTHS: [&str; 12] =
        ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    let word = word.trim_end_matches('.');
    MONTHS.iter().position(|month| word.len() >= 3 && month.starts_with(word)).map(|at| at as u32 + 1)
}

/// "1am", "1:30pm" or "13:00".
fn clock(text: &str) -> Option<String> {
    let (time, half) = match text.strip_suffix("am").map(|t| (t, 0)).or_else(|| text.strip_suffix("pm").map(|t| (t, 12))) {
        Some((time, half)) => (time, Some(half)),
        None => (text, None),
    };
    let (hour, minute) = match time.split_once(':') {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute.parse().ok()?),
        Some(_) => return None,
        // A number alone may be anything.
        None => (time, half.map(|_| 0)?),
    };
    let hour: u32 = hour.parse().ok()?;
    let hour = match half {
        Some(half) => (1..=12).contains(&hour).then_some(hour % 12 + half)?,
        None => hour,
    };
    (hour < 24 && minute < 60).then(|| hour_in_words(hour, minute))
}

fn hour_in_words(hour: u32, minute: u32) -> String {
    let at = if hour < 2 { "à" } else { "às" };
    if minute == 0 { format!("{at} {hour}h") } else { format!("{at} {hour}h{minute:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_tells_when_it_is_over() {
        for (said, when) in [
            // word for word, as `claude` 2.1.355 writes it
            ("You've hit your weekly limit · resets Dec 28, 1am (America/Sao_Paulo)", "em 28/12, à 1h"),
            ("You've hit your session limit · resets 3pm (America/Sao_Paulo)", "às 15h"),
            // and other ways it was written, or may be
            ("You've hit your limit · resets 12:30am", "à 0h30"),
            ("5-hour limit reached ∙ resets 12pm", "às 12h"),
            ("Weekly limit reached ∙ resets Jan 2, 2027, 10:05 pm (UTC)", "em 02/01, às 22h05"),
            ("You've hit your weekly limit · resets December 28 at 1:00 AM.", "em 28/12, à 1h"),
            ("You've hit your weekly limit · resets Feb 29, 13:00\nmore", "em 29/02, às 13h"),
        ] {
            assert_eq!(of_the_account(said).as_deref(), Some(format!("o limite de uso do Claude acabou; volta {when}").as_str()), "{said}");
        }
        let at = DateTime::from_timestamp(1_798_430_400, 0).unwrap().with_timezone(&Local);
        let old = of_the_account("Claude AI usage limit reached|1798430400").unwrap();
        assert!(old.contains(&at.format("volta em %d/%m, à").to_string()), "{old}");
    }

    #[test]
    fn a_time_that_cannot_be_read_is_left_out_and_never_repeated() {
        for said in [
            "You've hit your weekly limit",
            "You've hit your weekly limit · resets soon",
            "You've hit your weekly limit · resets Dec 32, 1am",
            "You've hit your weekly limit · resets Dec 28",
            "You've hit your weekly limit · resets Dec 28, 25:00",
            "You've hit your weekly limit · resets 13pm",
            "You've hit your weekly limit · resets 28",
            "You've hit your weekly limit · resets Monday 1am",
            "You've hit your weekly limit · resets ",
            "You've hit your weekly limit · resets água às 1h",
            "Claude AI usage limit reached|soon",
            "Claude AI usage limit reached|99999999999999999999",
        ] {
            assert_eq!(of_the_account(said).as_deref(), Some("o limite de uso do Claude acabou por enquanto"), "{said}");
        }
    }

    #[test]
    fn without_an_account_it_says_what_to_do() {
        for said in [
            "Not logged in · Please run /login",
            "Failed to authenticate: OAuth session expired and could not be refreshed",
            "Invalid API key · Fix external API key",
        ] {
            assert_eq!(of_the_account(said), Some(no_login()), "{said}");
        }
        assert!(no_login().ends_with("claude auth login"));
        let home = Some("/home/x".to_string());
        assert_eq!(sign_in(None, home.clone()), "claude auth login");
        assert_eq!(sign_in(Some("/home/x/.local/share/lumeos/dive-claude".into()), home.clone()), "lume-dive-login");
        assert_eq!(sign_in(Some("/home/x/other".into()), home.clone()), "CLAUDE_CONFIG_DIR=~/other claude auth login");
        assert_eq!(sign_in(Some("/home/xy/a".into()), home), "CLAUDE_CONFIG_DIR=/home/xy/a claude auth login");
        assert_eq!(of_the_account("Claude worker exited unexpectedly"), None);
    }
}
