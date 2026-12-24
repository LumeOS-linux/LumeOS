// SPDX-License-Identifier: GPL-3.0-or-later
//! Why `claude` turned a question down for the account, in the user's words. Only the time it gives is
//! read: nothing it wrote is repeated.

use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike};

use crate::keyper::NoKey;

/// Goes before what `claude` said when an aim failed for the account: no other try helps.
pub const NO_ACCOUNT: &str = "Claude did not take the question: ";

/// How a key is put in its file.
const PUT_THE_KEY: &str = "Para gravar a chave, rode no terminal: lume-dive-key";
const TUNNEL_OUT: &str = "o Keyper não respondeu, e é dele que vêm as contas do Claude. Veja se o túnel dele está no ar e peça de novo";
const BROKE_OFF: &str = "a conexão com o Keyper caiu antes de a resposta chegar inteira. Peça de novo";
const STUMBLED: &str = "o Claude está com problemas ou sobrecarregado agora. Peça de novo daqui a pouco";
const NO_ROOM: &str = "nenhuma conta do Claude no Keyper tem cota agora. Tente mais tarde";
const NO_LOGIN: &str = "a conta do Claude precisa entrar de novo no Keyper";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    NoKey(NoKey),
    BadKey,
    NoRoom,
    Limit,
    NoLogin,
    /// Nobody at the port.
    Out,
    /// The answer did not come, or not whole.
    BrokeOff,
    /// The service answered that it cannot now.
    Stumbled,
}

fn kind(error: &str) -> Option<Refusal> {
    if let Some(why) = NoKey::ALL.into_iter().find(|why| why.error() == error) {
        return Some(Refusal::NoKey(why));
    }
    let lower = error.to_lowercase();
    // By what Keyper and `claude` say, the first that fits.
    const SAID: [(Refusal, &[&str]); 8] = [
        (Refusal::BadKey, &["local claude transport only"]),
        (Refusal::NoRoom, &["no account in the pool"]),
        (Refusal::Out, &["keyper does not answer", "connectionrefused", "econnrefused", "connection refused", "unable to connect", "can't reach"]),
        (Refusal::BrokeOff, &[
            "econnreset", "connection closed", "connection lost", "connection error", "socket hang up", "mid-response", "mid-stream",
            "response was produced", "never arrived", "stopped arriving", "stream_truncated", "empty or malformed response", "response stream was malformed",
        ]),
        (Refusal::Stumbled, &["api error: 5", "overloaded", "not your usage limit"]),
        (Refusal::Limit, &["limit"]),
        (Refusal::NoLogin, &["login", "logged in", "api key", "authentic"]),
        (Refusal::Stumbled, &["internal server error"]),
    ];
    SAID.iter().find(|(_, words)| words.iter().any(|word| lower.contains(word))).map(|(kind, _)| *kind)
}

/// `None` when it is not about the account, or about Keyper, which has it.
pub fn of_the_account(error: &str) -> Option<String> {
    Some(match kind(error)? {
        Refusal::NoKey(NoKey::Missing) => format!("falta a chave do Keyper. {PUT_THE_KEY}"),
        Refusal::NoKey(NoKey::Unsafe) => format!("a chave do Keyper está num arquivo que não é só seu, então o Dive não a usou. {PUT_THE_KEY}"),
        Refusal::NoKey(NoKey::Unreadable) => format!("o arquivo da chave do Keyper não tem uma chave. {PUT_THE_KEY}"),
        Refusal::BadKey => format!("o Keyper recusou a chave do Dive. {PUT_THE_KEY}"),
        Refusal::NoRoom => NO_ROOM.into(),
        Refusal::Limit => back_at(error).map_or_else(
            || "o limite de uso do Claude acabou por enquanto".into(),
            |when| format!("o limite de uso do Claude acabou; volta {when}"),
        ),
        Refusal::NoLogin => NO_LOGIN.into(),
        Refusal::Out => TUNNEL_OUT.into(),
        Refusal::BrokeOff => BROKE_OFF.into(),
        Refusal::Stumbled => STUMBLED.into(),
    })
}

/// One word for the record, and nothing of what was written.
pub fn class(error: &str) -> &'static str {
    match kind(error) {
        Some(Refusal::NoKey(_)) => "no key",
        Some(Refusal::BadKey) => "bad key",
        Some(Refusal::NoRoom) => "no room",
        Some(Refusal::Limit) => "limit",
        Some(Refusal::NoLogin) => "no login",
        Some(Refusal::Out) => "out",
        Some(Refusal::BrokeOff) => "broke off",
        Some(Refusal::Stumbled) => "stumbled",
        None => "other",
    }
}

/// Whether it is worth asking once more. Never for the account, and never for one that took its time.
pub fn may_pass(error: &str) -> bool {
    matches!(kind(error), Some(Refusal::Out | Refusal::BrokeOff | Refusal::Stumbled))
}

/// Whether the connection went while a model was at work, and not before it began.
pub fn is_cut(error: &str) -> bool {
    error != crate::keyper::NOT_THERE && matches!(kind(error), Some(Refusal::Out | Refusal::BrokeOff))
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
    fn each_way_of_having_no_account_says_what_to_do() {
        for (said, told) in [
            (NoKey::Missing.error(), "falta a chave do Keyper. Para gravar a chave, rode no terminal: lume-dive-key"),
            (NoKey::Unsafe.error(), "a chave do Keyper está num arquivo que não é só seu, então o Dive não a usou. Para gravar a chave, rode no terminal: lume-dive-key"),
            (NoKey::Unreadable.error(), "o arquivo da chave do Keyper não tem uma chave. Para gravar a chave, rode no terminal: lume-dive-key"),
            ("API Error: 403 Local Claude transport only.", "o Keyper recusou a chave do Dive. Para gravar a chave, rode no terminal: lume-dive-key"),
            ("API Error: Request rejected (429) · No account in the pool can serve this model right now; try again later or add another account in Settings.", NO_ROOM),
            ("Unable to connect to API (ConnectionRefused)", TUNNEL_OUT),
            ("Failed to authenticate: OAuth session expired and could not be refreshed", NO_LOGIN),
            ("Not logged in · Please run /login", NO_LOGIN),
        ] {
            assert_eq!(of_the_account(said).as_deref(), Some(told), "{said}");
            assert_eq!(may_pass(said), told == TUNNEL_OUT, "{said}");
        }
        assert_eq!(of_the_account("Claude worker exited unexpectedly"), None);
    }

    #[test]
    fn what_may_pass_is_known_and_has_its_words() {
        for (said, told) in [
            // as `claude` 2.1.355 writes it, without the address and the counts
            ("API Error: 502 Overloaded. This is a server-side issue, usually temporary — try again in a moment. If it persists, check your inference gateway.", STUMBLED),
            ("API Error: Connection dropped (ECONNRESET). Check the gateway set in ANTHROPIC_BASE_URL, then try again.", BROKE_OFF),
            ("API Error: Connection refused — a firewall or proxy may be blocking it (ECONNREFUSED)", TUNNEL_OUT),
            ("API Error: API returned an empty or malformed response (HTTP 200) — check for a proxy or gateway intercepting the request. This was the non-streaming retry of streaming request (no Anthropic request-id), which failed with: stream_truncated, StreamTruncatedError", BROKE_OFF),
            // and other ways it was written, or may be
            ("API Error: 529 Overloaded", STUMBLED),
            ("API Error: 502 The model API did not respond.", STUMBLED),
            ("API Error: Server is temporarily limiting requests (not your usage limit)", STUMBLED),
            ("API Error: Connection closed mid-response. The response above may be incomplete.", BROKE_OFF),
            ("Connection lost before a response was produced. Try again.", BROKE_OFF),
            ("The response stalled before a response was produced", BROKE_OFF),
            ("Part of the response never arrived", BROKE_OFF),
            (crate::keyper::NOT_THERE, TUNNEL_OUT),
        ] {
            assert_eq!((may_pass(said), of_the_account(said).as_deref()), (true, Some(told)), "{said}");
        }
        for said in [crate::engine::NO_ANSWER, "Cancelled by user.", "API Error: 400 bad", "the JSON in this file is malformed", "Claude worker exited unexpectedly", "You've hit your weekly limit"] {
            assert!(!may_pass(said) && !is_cut(said), "{said}");
        }
        assert!(!is_cut(crate::keyper::NOT_THERE), "nothing had begun");
    }
}
