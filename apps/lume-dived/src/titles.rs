// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether two titles are of the same thing.

use crate::router::fold_accents;

/// Whether a window is where it was by its title. The count of what is new, a clock that goes on and the mark of
/// what is not saved say nothing of it. The mark counts when the window would close. No other digit is let
/// through: "Contrato (1)" and "Contrato (2)" are two documents.
pub fn same_title(a: &str, b: &str, closes: bool) -> bool {
    let (a, b) = (bare_title(a, closes), bare_title(b, closes));
    let goes_on = |(a, b): (&(u32, bool), &(u32, bool))| {
        // After 23:59 comes 00:00. What has more hours than a day is no clock of one.
        let (day, most) = if a.1 { (86_400, 120) } else { (1_440, 2) };
        let apart = a.0.abs_diff(b.0);
        a.1 == b.1 && (apart <= most || a.0.max(b.0) < day && day - apart <= most)
    };
    a.0 == b.0 && a.1.len() == b.1.len() && a.1.iter().zip(&b.1).all(goes_on)
}

/// A title without what changes by itself, and the clocks in it: seconds and `true`, or minutes for "12:04".
fn bare_title<'a>(title: &'a str, closes: bool) -> (String, Vec<(u32, bool)>) {
    const NEWS: &[&str] = &["nova", "novas", "novo", "novos", "new", "unread", "nao", "mensagem", "mensagens", "message", "messages", "notificacao", "notificacoes", "notification", "notifications"];
    let marks: &[char] = if closes { &[] } else { &['*', '●', '•'] };
    let mut rest = title.trim();
    // "(3) Inbox", "*(3) Inbox" and "[3] Slack". The last one may as well be a number of a document: when the
    // window would close, it counts.
    let count = |rest: &'a str| {
        let rest = rest.trim_start_matches(marks).trim_start();
        let round = rest.strip_prefix('(').and_then(|rest| rest.split_once(')'));
        round.or_else(|| rest.strip_prefix('[').filter(|_| !closes)?.split_once(']'))
    };
    while let Some((count, next)) = count(rest) {
        if count.trim_end_matches('+').parse::<u32>().is_err() || next.trim().is_empty() {
            break;
        }
        rest = next.trim();
    }
    let words: Vec<&str> = rest.split_whitespace().collect();
    let mut clocks = Vec::new();
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while at < words.len() {
        // The mark stands at either end of the name of the document: "*nota", "nota * - Editor".
        let word = words[at].trim_start_matches(marks).trim_end_matches(marks);
        let news = |word: &&str| NEWS.contains(&fold_accents(word).as_str());
        at += 1;
        if word.is_empty() && !words[at - 1].is_empty() {
            continue;
        }
        if let Some(clock) = clock(word) {
            clocks.push(clock);
            out.push("\u{0}clock".into());
        } else if word.parse::<u32>().is_ok() && words.get(at).is_some_and(news) {
            // "3 novas", and "1 nova" too
            at += 1;
            out.push("\u{0}news".into());
        } else {
            out.push(word.to_string());
        }
    }
    // A title of nothing but marks is that.
    if out.is_empty() { (rest.to_string(), clocks) } else { (out.join(" "), clocks) }
}

/// "1:02:03" in seconds, and "12:04" in the smaller of its two parts.
fn clock(word: &str) -> Option<(u32, bool)> {
    let parts: Vec<u32> = word.split(':').map(|part| (part.len() <= 2).then(|| part.parse().ok()).flatten()).collect::<Option<_>>()?;
    match parts[..] {
        [a, b] if b < 60 => Some((a * 60 + b, false)),
        [a, b, c] if b < 60 && c < 60 => Some((a * 3600 + b * 60 + c, true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::same_title;

    #[test]
    fn what_changes_by_itself_in_a_title_is_no_other_thing() {
        for (a, b) in [("(3) WhatsApp", "(4) WhatsApp"), ("WhatsApp", "(1) WhatsApp"), ("nota", "*nota"), ("12:04", "12:05"), ("Pauta 3 novas", "Pauta 4 novas")] {
            assert!(same_title(a, b, false) && same_title(b, a, false), "{a} {b}");
        }
        for (a, b) in [("Contrato (1).pdf", "Contrato (2).pdf"), ("Correio", "Pedido 12"), ("nota", "")] {
            assert!(!same_title(a, b, false), "{a} {b}");
        }
        assert!(!same_title("nota", "*nota", true), "nobody saved it");
    }
}
