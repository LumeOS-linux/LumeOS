// SPDX-License-Identifier: GPL-3.0-or-later
//! One name for each key. A rule about keys that knows only some of the names of one ("ctrl", but
//! not "lctrl" or "0xffe3") is no rule, so a name becomes the one XKB has for it before anybody
//! looks at it, and lume-comp gets that one too. The list is closed: a name that is not in it is
//! turned down, also when lume-comp would find a key for it.

/// The names of a key, as they may be written, and the one it goes by. In lower case.
const NAMES: [(&[&str], &str); 42] = [
    (&["ctrl", "control", "lctrl", "control_l"], "Control_L"),
    (&["rctrl", "control_r"], "Control_R"),
    (&["shift", "lshift", "shift_l"], "Shift_L"),
    (&["rshift", "shift_r"], "Shift_R"),
    (&["alt", "lalt", "option", "alt_l"], "Alt_L"),
    (&["alt_r"], "Alt_R"),
    (&["ralt", "altgr", "iso_level3_shift"], "ISO_Level3_Shift"),
    (&["super", "meta", "logo", "win", "cmd", "command", "super_l"], "Super_L"),
    (&["super_r"], "Super_R"),
    (&["enter", "return"], "Return"),
    (&["kp_enter"], "KP_Enter"),
    (&["esc", "escape"], "Escape"),
    (&["tab"], "Tab"),
    (&["backspace", "bksp"], "BackSpace"),
    (&["delete", "del"], "Delete"),
    (&["insert", "ins"], "Insert"),
    (&["space", "spacebar"], "space"),
    (&["up"], "Up"),
    (&["down"], "Down"),
    (&["left"], "Left"),
    (&["right"], "Right"),
    (&["home"], "Home"),
    (&["end"], "End"),
    (&["pageup", "pgup", "page_up", "prior"], "Page_Up"),
    (&["pagedown", "pgdn", "page_down", "next"], "Page_Down"),
    (&["menu"], "Menu"),
    (&["f1"], "F1"),
    (&["f2"], "F2"),
    (&["f3"], "F3"),
    (&["f4"], "F4"),
    (&["f5"], "F5"),
    (&["f6"], "F6"),
    (&["f7"], "F7"),
    (&["f8"], "F8"),
    (&["f9"], "F9"),
    (&["f10"], "F10"),
    (&["f11"], "F11"),
    (&["f12"], "F12"),
    (&["plus"], "plus"),
    (&["minus"], "minus"),
    (&["comma"], "comma"),
    (&["period"], "period"),
];

/// What a key writes, and its name.
const SIGNS: [(&str, &str); 32] = [
    ("!", "exclam"), ("\"", "quotedbl"), ("#", "numbersign"), ("$", "dollar"), ("%", "percent"), ("&", "ampersand"),
    ("'", "apostrophe"), ("(", "parenleft"), (")", "parenright"), ("*", "asterisk"), ("+", "plus"), (",", "comma"),
    ("-", "minus"), (".", "period"), ("/", "slash"), (":", "colon"), (";", "semicolon"), ("<", "less"), ("=", "equal"),
    (">", "greater"), ("?", "question"), ("@", "at"), ("[", "bracketleft"), ("\\", "backslash"), ("]", "bracketright"),
    ("^", "asciicircum"), ("_", "underscore"), ("`", "grave"), ("{", "braceleft"), ("|", "bar"), ("}", "braceright"),
    ("~", "asciitilde"),
];

const LETTERS_AND_DIGITS: &str = "abcdefghijklmnopqrstuvwxyz0123456789";

/// The one name of the key called `name`, in any case. `None` for a name nobody listed.
pub fn canonical(name: &str) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    if let Some(at) = LETTERS_AND_DIGITS.find(&name).filter(|_| name.len() == 1) {
        return Some(&LETTERS_AND_DIGITS[at..=at]);
    }
    let sign = SIGNS.iter().find(|(sign, called)| name == *sign || name == *called).map(|(_, called)| *called);
    sign.or_else(|| NAMES.iter().find(|(names, _)| names.contains(&name.as_str())).map(|(_, called)| *called))
}

/// The keys of a combination, each by its one name: `["Ctrl+S"]` and `["lctrl", "s"]` are the same.
/// `None` when one of them has no name here, or there is none.
pub fn combo(keys: &[String]) -> Option<Vec<&'static str>> {
    let mut names = Vec::new();
    for key in keys {
        let key = key.trim();
        // "+" is a key too, also after another one.
        let (before, plus) = match key.strip_suffix('+') {
            Some("") => (None, true),
            Some(rest) => (Some(rest.strip_suffix('+')?), true),
            None => (Some(key), false),
        };
        for name in before.into_iter().flat_map(|names| names.split('+')) {
            names.push(canonical(name)?);
        }
        if plus {
            names.push("plus");
        }
    }
    // A capital alone is written with shift.
    if let ([key], [_]) = (keys, names.as_slice())
        && key.trim().len() == 1
        && key.trim().starts_with(|c: char| c.is_ascii_uppercase())
    {
        names.insert(0, "Shift_L");
    }
    (!names.is_empty()).then_some(names)
}

/// Whether this key, by its one name, is a Ctrl.
pub fn is_ctrl(name: &str) -> bool {
    matches!(name, "Control_L" | "Control_R")
}

pub fn is_shift(name: &str) -> bool {
    matches!(name, "Shift_L" | "Shift_R")
}

/// Alt and AltGr.
pub fn is_alt(name: &str) -> bool {
    matches!(name, "Alt_L" | "Alt_R" | "ISO_Level3_Shift")
}

pub fn is_super(name: &str) -> bool {
    matches!(name, "Super_L" | "Super_R")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(keys: &[&str]) -> Option<Vec<&'static str>> {
        combo(&keys.iter().map(|k| (*k).to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn every_name_of_a_key_is_the_same_key() {
        for ctrl in ["ctrl", "Control", "lctrl", "Control_L", " CTRL "] {
            assert_eq!(named(&[ctrl, "S"]), Some(vec!["Control_L", "s"]), "{ctrl}");
        }
        for (name, key) in [("command", "Super_L"), ("ins", "Insert"), ("PgDn", "Page_Down"), ("/", "slash"), ("f5", "F5"), ("7", "7")] {
            assert_eq!(canonical(name), Some(key), "{name}");
        }
        // what a rule compares with is a name of the list itself
        for (_, key) in NAMES {
            assert_eq!(canonical(key), Some(key));
        }
        for (_, key) in SIGNS {
            assert_eq!(canonical(key), Some(key));
        }
    }

    #[test]
    fn a_combination_may_come_in_one_word() {
        assert_eq!(named(&["Ctrl+Shift+T"]), Some(vec!["Control_L", "Shift_L", "t"]));
        assert_eq!(named(&["ctrl", "+"]), Some(vec!["Control_L", "plus"]));
        assert_eq!(named(&["ctrl++"]), Some(vec!["Control_L", "plus"]));
        assert_eq!(named(&["G"]), Some(vec!["Shift_L", "g"]), "a capital");
    }

    #[test]
    fn a_name_nobody_listed_is_no_key() {
        for name in ["U0073", "0x73", "0xffe3", "XF86Paste", "Paste", "Print", "KP_Insert", "ab", "", "ç", "ctrl+", "+s", "ctrl s"] {
            assert_eq!(named(&["ctrl", name]), None, "{name:?}");
        }
        assert_eq!(named(&[]), None);
    }
}
