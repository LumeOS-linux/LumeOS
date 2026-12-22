// SPDX-License-Identifier: GPL-3.0-only

//! The dead keys and AltGr of the Brazilian layout (ABNT2).

use unicode_normalization::char::compose;

/// The combining mark of a dead key.
fn mark(dead: char) -> Option<char> {
    Some(match dead {
        '´' => '\u{301}',
        '`' => '\u{300}',
        '~' => '\u{303}',
        '^' => '\u{302}',
        '¨' => '\u{308}',
        _ => return None,
    })
}

pub fn is_dead(c: char) -> bool {
    mark(c).is_some()
}

/// What `next` types after the dead key `dead`: one letter where there is
/// one, the sign for a space, else the sign and then `next`.
pub fn after_dead(dead: char, next: &str) -> String {
    if next == " " {
        return dead.to_string();
    }
    let mut chars = next.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && let Some(one) = mark(dead).and_then(|m| compose(c, m))
    {
        return one.to_string();
    }
    format!("{dead}{next}")
}

/// The third level of the key that types `base`, with AltGr held (xkb's
/// `br(abnt2)`).
pub fn alt_gr(base: &str) -> Option<&'static str> {
    Some(match base {
        "1" => "¹",
        "2" => "²",
        "3" => "³",
        "4" => "£",
        "5" => "¢",
        "6" => "¬",
        "-" => "\\",
        "=" => "§",
        "q" => "/",
        "w" => "?",
        "e" => "€",
        "[" => "ª",
        "]" => "º",
        "c" => "₢",
        "m" => "µ",
        _ => return None,
    })
}

/// `s` as Shift or Caps Lock types it.
pub fn upper(s: &str) -> String {
    // Not `SS`: one key, one letter.
    if s == "ß" { "ẞ".into() } else { s.to_uppercase() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_keys_make_the_letters_of_portuguese_and_more() {
        for (dead, bases, want) in [
            ('´', "aeioucAEIOUn", "áéíóúćÁÉÍÓÚń"),
            ('`', "aA", "àÀ"),
            ('~', "aonAON", "ãõñÃÕÑ"),
            ('^', "aeoAEO", "âêôÂÊÔ"),
            ('¨', "uUi", "üÜï"),
        ] {
            let got: String = bases.chars().map(|c| after_dead(dead, &c.to_string())).collect();
            assert_eq!(got, want, "{dead}");
        }
    }

    #[test]
    fn a_dead_key_and_a_space_give_the_sign_and_nothing_is_lost() {
        for dead in "´`~^¨".chars() {
            assert!(is_dead(dead));
            assert_eq!(after_dead(dead, " "), dead.to_string());
        }
        assert_eq!(after_dead('~', "z"), "~z");
        assert_eq!(after_dead('´', "R$"), "´R$");
        assert!(!is_dead('a') && !is_dead('"'));
    }
}
