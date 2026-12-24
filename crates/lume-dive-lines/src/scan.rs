// SPDX-License-Identifier: GPL-3.0-or-later
//! What the lines are looked at with. Freefall has regular expressions here; each function names the one it stands for, and the
//! cases of `tests/parity.rs` hold them to it.

use crate::text::{digit_value, is_space, is_word, lstrip, rstrip, strip};

fn name_len(s: &str) -> usize {
    s.find(|c: char| !(c.is_ascii_alphabetic() || c == '_')).unwrap_or(s.len())
}

fn digits_len(s: &str) -> usize {
    s.find(|c: char| digit_value(c).is_none()).unwrap_or(s.len())
}

/// `^\s*(?:[-*•>]+\s*|\d+[.)]\s+|`+)?`: the line without the mark of a list, a quotation or code.
pub fn after_prefix(s: &str) -> &str {
    let s = lstrip(s);
    let bare = s.trim_start_matches(['-', '*', '•', '>']);
    if bare.len() < s.len() {
        return lstrip(bare);
    }
    let digits = digits_len(s);
    if digits > 0
        && let Some(rest) = s[digits..].strip_prefix(['.', ')'])
        && rest.starts_with(is_space)
    {
        return lstrip(rest);
    }
    s.trim_start_matches('`')
}

/// `^([A-Za-z_]+)\((.*)\)\s*;?$`: a line written as a call. The name, and what is between the parentheses.
pub fn call(s: &str) -> Option<(&str, &str)> {
    let name = name_len(s);
    let rest = s[name..].strip_prefix('(').filter(|_| name > 0)?;
    let args = rstrip(rest.strip_suffix(';').unwrap_or(rest)).strip_suffix(')')?;
    (!args.contains('\n')).then_some((&s[..name], args))
}

/// `([A-Za-z_]+)\b(.*)$`: the first word, and the rest.
pub fn verb(s: &str) -> Option<(&str, &str)> {
    let (name, rest) = s.split_at(name_len(s));
    (!name.is_empty() && !rest.starts_with(is_word) && !rest.contains('\n')).then_some((name, rest))
}

/// `-?\d+(?:\.\d+)?` at the beginning: how many bytes the number has.
pub fn num(s: &str) -> Option<usize> {
    let sign = usize::from(s.starts_with('-'));
    let whole = digits_len(&s[sign..]);
    if whole == 0 {
        return None;
    }
    let end = sign + whole;
    let part = s[end..].strip_prefix('.').map_or(0, digits_len);
    Some(if part == 0 { end } else { end + 1 + part })
}

/// `#(\d{1,6})\b(.*)$`: the number of an element, and the rest.
pub fn element(s: &str) -> Option<(&str, &str)> {
    let s = s.strip_prefix('#')?;
    let (digits, rest) = s.split_at(digits_len(s));
    ((1..=6).contains(&digits.chars().count()) && !rest.starts_with(is_word)).then_some((digits, rest))
}

/// What is between `[\s,]+`.
pub fn tokens(s: &str) -> Vec<&str> {
    s.split(|c: char| is_space(c) || c == ',').filter(|t| !t.is_empty()).collect()
}

/// `[A-Za-z0-9_-]+`, all of it.
pub fn is_a_tag(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `80wpm "text"`, `80 WPM: "text"`: the digits of the speed, and what comes after it.
pub fn pace(s: &str) -> Option<(&str, &str)> {
    let (digits, rest) = s.split_at(digits_len(s));
    let rest = lstrip(rest);
    let after = rest.get(..3).filter(|unit| unit.eq_ignore_ascii_case("wpm")).map(|_| &rest[3..])?;
    if digits.is_empty() || after.starts_with(is_word) {
        return None;
    }
    let after = strip(after);
    Some((digits, after.strip_prefix(':').map_or(after, strip)))
}

/// Whether a speed comes after a quoted text: `"text" 80wpm`.
pub fn pace_after(s: &str) -> bool {
    let s = strip(s.strip_prefix(':').unwrap_or(s));
    let Some(quote) = s.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return false;
    };
    s.rfind(quote).filter(|at| *at > 0).is_some_and(|at| pace(strip(&s[at + 1..])).is_some_and(|(_, rest)| rest.is_empty()))
}

/// The words of a line. One in quotes may have spaces and escapes, as the text of `type`. `None` when a quote does not close.
pub fn words(s: &str) -> Option<Vec<String>> {
    let (mut out, mut rest) = (vec![], strip(s));
    while let Some(first) = rest.chars().next() {
        let end = if matches!(first, '"' | '\'') {
            let mut escaped = false;
            let close = rest[1..].find(|c| {
                let closes = c == first && !escaped;
                escaped = c == '\\' && !escaped;
                closes
            })?;
            close + 2
        } else {
            rest.find(is_space).unwrap_or(rest.len())
        };
        out.push(crate::commands::unquote(&rest[..end]));
        rest = lstrip(&rest[end..]);
    }
    Some(out)
}
